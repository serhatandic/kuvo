// One real Antigravity turn on Gemini 4 Hydrogen through the Rust box, in a temp home with only
// read-only copies of the sign-in files needed (never refreshing a token, deleted after).
// Set KUVO_CONFORMANCE_AGY to the `agy` binary and KUVO_CONFORMANCE_AGY_PROFILE to the profile
// folder containing `antigravity-acp/antigravity-oauth-token` and `antigravity-acp/kuvo-sign-in.json`.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import {
  boxBinary, isolatedEnv, localRelay, openLine, privateHome, request, scratch, startBox, until, write,
} from "./adapter.mjs";
import { answerSessionAsk, sessionAsks, stopFixtureHolders } from "./claude.mjs";

const program = process.env.KUVO_CONFORMANCE_AGY;
const sourceProfile = process.env.KUVO_CONFORMANCE_AGY_PROFILE;
const modelId = process.env.KUVO_CONFORMANCE_AGY_MODEL || "gemini-4-hydrogen";
// For the case of a command it leaves running: how long it runs, in minutes (none: skipped), and
// on which of agy's models (one of its own Claude or GPT models spares its Gemini week).
const leftMinutes = Number(process.env.KUVO_CONFORMANCE_AGY_LEFT_MINUTES || 0);
const leftModel = process.env.KUVO_CONFORMANCE_AGY_LEFT_MODEL || "claude-sonnet-5-5";
const provider = "antigravity";
const headers = { "x-kuvo-from": "app" };

function digestFile(file) {
  return createHash("sha256").update(fs.readFileSync(file)).digest("hex");
}

function copyPrivate(from, to, mode = 0o400) {
  fs.mkdirSync(path.dirname(to), { recursive: true, mode: 0o700 });
  fs.copyFileSync(from, to);
  fs.chmodSync(to, mode);
}

/** A box in a temporary home of its own on the real `agy`, signed in with read-only copies of
 * the sign-in files; `close` stops it and deletes the home. */
async function startLive(prepare = () => {}) {
  const root = fs.realpathSync(scratch());
  const home = path.join(root, "box");
  const work = path.join(root, "work");
  const relay = await localRelay();
  let box;
  const close = async () => {
    await box?.stop();
    await stopFixtureHolders(home);
    await relay.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
    assert.equal(fs.existsSync(root), false, `Temp home wasn't deleted: ${root}`);
  };
  try {
    privateHome(home);
    fs.mkdirSync(work, { recursive: true });
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    write(path.join(home, "box", "opencode.json"), "{}\n");

    // Copy only the files `agy` and the box need, read-only, mode 0400/0600; never log any token.
    const dstProfile = path.join(home, "agents", "antigravity", "profile");
    const srcAcp = path.join(sourceProfile, "antigravity-acp");
    const dstAcp = path.join(dstProfile, "antigravity-acp");
    const srcToken = path.join(srcAcp, "antigravity-oauth-token");
    const dstToken = path.join(dstAcp, "antigravity-oauth-token");
    assert.ok(fs.existsSync(srcToken), "Source profile is missing antigravity-oauth-token.");
    assert.ok(fs.existsSync(path.join(srcAcp, "kuvo-sign-in.json")), "Source profile is missing kuvo-sign-in.json.");
    copyPrivate(srcToken, dstToken, 0o400);
    copyPrivate(path.join(srcAcp, "kuvo-sign-in.json"), path.join(dstAcp, "kuvo-sign-in.json"), 0o400);
    if (fs.existsSync(path.join(srcAcp, "settings.json"))) {
      copyPrivate(path.join(srcAcp, "settings.json"), path.join(dstAcp, "settings.json"), 0o400);
    }
    if (fs.existsSync(path.join(sourceProfile, "kuvo-models.json"))) {
      copyPrivate(path.join(sourceProfile, "kuvo-models.json"), path.join(dstProfile, "kuvo-models.json"), 0o600);
    }
    const tokenBefore = {
      digest: digestFile(dstToken),
      size: fs.statSync(dstToken).size,
      mtimeMs: fs.statSync(dstToken).mtimeMs,
    };

    const base = isolatedEnv(root);
    const bin = path.join(base.HOME, ".local", "bin");
    fs.mkdirSync(bin, { recursive: true });
    const realProgram = fs.realpathSync(program);
    if (process.platform === "win32") {
      fs.writeFileSync(path.join(bin, "agy.cmd"), `@"${realProgram}" %*\r\n`);
    } else {
      fs.writeFileSync(path.join(bin, "agy"), `#!/bin/sh\nexec "${realProgram}" "$@"\n`, { mode: 0o755 });
    }
    const system = process.platform === "win32" ? path.join(base.SystemRoot, "System32") : "/usr/bin:/bin";
    const env = {
      ...base,
      KUVO_TEST_PATH_ONLY: "1",
      KUVO_SANDBOX: "off",
      KUVO_TEST_PRICE_FEEDS: "off",
      PATH: [bin, system].join(path.delimiter),
    };

    prepare(home);
    box = startBox({ binary: boxBinary(), home, env, relay });
    const listener = await box.ready();
    const call = (method, route, body) => request(listener, method, route, body, headers, 60000);
    return { box, listener, call, work, home, dstToken, tokenBefore, close };
  } catch (error) {
    await close();
    throw error;
  }
}

test("a real Antigravity turn on Gemini 4 Hydrogen streams to the app's feed and ends cleanly", {
  skip: !(program && sourceProfile) && "Set KUVO_CONFORMANCE_AGY and KUVO_CONFORMANCE_AGY_PROFILE.",
  timeout: 240000,
}, async () => {
  const { box, listener, call, work, dstToken, tokenBefore, close } = await startLive();
  let line;
  try {
    // Follow the app's agents feed on the line before starting the turn.
    const watch = Buffer.from(JSON.stringify({ agents: "kuvo/agents/api/event" })).toString("base64url");
    line = await openLine(listener, "?watch=" + watch);
    const feedEvents = [];
    let connected = false;
    const reader = (async () => {
      try {
        for await (const frame of line.frames()) {
          if (frame?.t !== "agents" || !frame.d?.type) continue;
          if (frame.d.type === "server.connected") connected = true;
          feedEvents.push(frame.d);
        }
      } catch {
        // Closed on teardown.
      }
    })();
    await until(() => connected, "The agents feed never connected.", 15000);

    const accounts = await call("GET", "kuvo/agents/api/integration");
    assert.equal(accounts.status, 200, accounts.text);
    const row = accounts.json.data.find((each) => each.id === provider);
    assert.ok(row && row.connections?.length > 0, `Antigravity wasn't signed in: ${JSON.stringify(row)}`);

    const offered = await call("GET", "kuvo/models/offered");
    assert.equal(offered.status, 200, offered.text);
    const model = offered.json.models.find((each) => each.providerID === provider && each.id === modelId);
    assert.ok(model, `${modelId} wasn't offered: ${JSON.stringify(offered.json.models.filter((m) => m.providerID === provider).map((m) => m.id))}`);

    const started = await call("POST", "kuvo/sessions", {
      folder: work,
      model: { providerID: provider, id: modelId },
      approval: "askFirst",
    });
    assert.equal(started.status, 200, started.text);
    const id = started.json.info?.id ?? started.json.id;
    assert.ok(id, started.text);

    const sent = await call("POST", `kuvo/sessions/${id}/send`, {
      id: `msg_${Date.now().toString(36)}agylive`,
      words: "Reply with the word OK.",
      delivery: "steer",
    });
    assert.equal(sent.status, 200, sent.text);

    let rows = [];
    await until(async () => {
      rows = (await call("GET", `kuvo/agents/api/session/${id}/message?limit=50&order=asc`)).json?.data ?? [];
      return rows.some((each) => each.type === "idle");
    }, () => `The Antigravity turn never ended: ${JSON.stringify(rows).slice(-1200)}\n${box.log()}`, 180000, 500);

    const idle = rows.filter((each) => each.type === "idle").at(-1);
    assert.equal(idle.outcome ?? "succeeded", "succeeded", JSON.stringify(idle));
    const said = rows
      .filter((each) => each.type === "assistant")
      .flatMap((each) => each.content ?? [])
      .filter((part) => part.type === "text")
      .map((part) => part.text)
      .join("");
    assert.match(said, /\bOK\b/i, `Unexpected reply: ${JSON.stringify(said)}`);

    // Prove the turn lifecycle streamed to the app's feed.
    await until(
      () => feedEvents.some((ev) => ev.type === "session.idle" && ev.data?.sessionID === id),
      () => `Feed never saw session.idle for ${id}: ${JSON.stringify(feedEvents.map((e) => [e.type, e.data?.sessionID]))}`,
      10000,
    );
    const types = feedEvents.filter((ev) => ev.data?.sessionID === id).map((ev) => ev.type);
    assert.ok(types.includes("session.execution.started"), `Missing execution.started in feed: ${JSON.stringify(types)}`);
    assert.ok(types.includes("session.execution.succeeded"), `Missing execution.succeeded in feed: ${JSON.stringify(types)}`);
    assert.ok(types.includes("session.idle"), `Missing session.idle in feed: ${JSON.stringify(types)}`);

    // Prove no token refresh modified the copied token file.
    const tokenAfter = {
      digest: digestFile(dstToken),
      size: fs.statSync(dstToken).size,
      mtimeMs: fs.statSync(dstToken).mtimeMs,
    };
    assert.deepEqual(tokenAfter, tokenBefore, "The copied OAuth token was modified during the run!");
    console.log(`Live Antigravity: ${model.id} (${model.name}), reply=${JSON.stringify(said.trim())}, feed=${JSON.stringify(types)}`);
    line.close();
    await reader;
  } finally {
    line?.close();
    await close();
  }
});

// (#5681, #5666 on the real agy: its Kuvo tools were refused, and a command it left running was
// stopped with agy once its record had its last words.)
test("a real Antigravity session uses Kuvo's tools, and a command it leaves running keeps running while another chat comes and goes, and its result comes back", {
  skip: !(program && sourceProfile && leftMinutes) && "Set KUVO_CONFORMANCE_AGY, KUVO_CONFORMANCE_AGY_PROFILE and KUVO_CONFORMANCE_AGY_LEFT_MINUTES.",
  timeout: (leftMinutes + 10) * 60000,
}, async () => {
  const { call, listener, work, close } = await startLive();
  const seconds = Math.round(leftMinutes * 60);
  // (Its commands are asked about: each ask is allowed once, as you would.)
  let allowing = true;
  const allow = async (id) => {
    while (allowing) {
      for (const ask of await sessionAsks(listener, id).catch(() => [])) {
        if (ask.kind === "permission") await answerSessionAsk(listener, id, ask.id, { answer: "once" }).catch(() => {});
      }
      await new Promise((done) => setTimeout(done, 1000));
    }
  };
  const start = async (words) => {
    const started = await call("POST", "kuvo/sessions", { folder: work, model: { providerID: provider, id: leftModel }, approval: "askFirst" });
    assert.equal(started.status, 200, started.text);
    const id = started.json.info?.id ?? started.json.id;
    const sent = await call("POST", `kuvo/sessions/${id}/send`, { id: `msg_${Date.now().toString(36)}agyleft`, words, delivery: "steer" });
    assert.equal(sent.status, 200, sent.text);
    allow(id);
    return id;
  };
  const rows = async (id) => (await call("GET", `kuvo/agents/api/session/${id}/message?limit=200&order=asc`)).json?.data ?? [];
  const said = (list) => list.filter((row) => row.type === "assistant").flatMap((row) => row.content ?? []).filter((part) => part.type === "text").map((part) => part.text).join("");
  const tools = (list) => list.filter((row) => row.type === "assistant").flatMap((row) => row.content ?? []).filter((part) => part.type === "tool");
  try {
    const first = await start([
      "Do these in order, without asking me anything:",
      "1. Call Kuvo's vault_items tool, then Kuvo's queue_add tool with the title \"Left running check\".",
      `2. Run this command in the background with your own command tool, without waiting for it: \`sleep ${seconds}; echo left-running-done\``,
      "3. End your turn at once, saying only \"Left it running.\"",
      "When the command finishes, reply with exactly what it printed.",
    ].join("\n"));
    let list = [];
    await until(async () => said(list = await rows(first)).includes("Left it running"), () => `It never left the command running: ${JSON.stringify(list).slice(-1500)}`, 300000, 1000);
    const refused = tools(list).filter((tool) => /isn't running in it/.test(JSON.stringify(tool.state)));
    assert.deepEqual(refused.map((tool) => [tool.name, tool.state?.input]), [], `Kuvo's tools were refused: ${JSON.stringify(tools(list).map((tool) => [tool.name, tool.state?.status, tool.state?.input]))}`);
    for (const name of ["kuvo_vault_items", "kuvo_queue_add"]) {
      assert.equal(tools(list).find((tool) => tool.name === name)?.state?.status, "completed", `${name}: ${JSON.stringify(tools(list).map((tool) => [tool.name, tool.state?.status]))}`);
    }
    await new Promise((done) => setTimeout(done, 30000));
    assert.equal((await rows(first)).some((row) => row.type === "idle"), false, "The turn ended with the command running.");

    // Another chat comes and goes meanwhile.
    const second = await start("Reply with the word OK.");
    await until(async () => (await rows(second)).some((row) => row.type === "idle"), "The second chat never ended.", 300000, 1000);
    const active = await call("GET", "kuvo/agents/api/session/active");
    assert.ok(active.json?.data?.[first], `The first isn't working: ${JSON.stringify(active.json)}`);

    await until(async () => (list = await rows(first)).some((row) => row.type === "idle"), () => `The first never ended: ${JSON.stringify(list).slice(-1500)}`, (leftMinutes + 5) * 60000, 5000);
    assert.equal(list.filter((row) => row.type === "idle").at(-1).outcome ?? "succeeded", "succeeded", JSON.stringify(list.slice(-2)));
    assert.match(said(list), /left-running-done/, said(list));
    console.log(`Live Antigravity left running ${leftMinutes} min on ${leftModel}: ${JSON.stringify(said(list).trim().slice(-200))}`);
  } finally {
    allowing = false;
    await close();
  }
});

// (#5776 on the real agy: a message sent while it waited on a command it left running waited for
// the command's end.)
test("a message to a real Antigravity session waiting on a command it left running is answered at once, and the command's result still comes back", {
  skip: !(program && sourceProfile && leftMinutes) && "Set KUVO_CONFORMANCE_AGY, KUVO_CONFORMANCE_AGY_PROFILE and KUVO_CONFORMANCE_AGY_LEFT_MINUTES.",
  timeout: (leftMinutes + 10) * 60000,
}, async () => {
  const { call, listener, work, close } = await startLive();
  const seconds = Math.round(leftMinutes * 60);
  let allowing = true;
  const allow = async (id) => {
    while (allowing) {
      for (const ask of await sessionAsks(listener, id).catch(() => [])) {
        if (ask.kind === "permission") await answerSessionAsk(listener, id, ask.id, { answer: "once" }).catch(() => {});
      }
      await new Promise((done) => setTimeout(done, 1000));
    }
  };
  const rows = async (id) => (await call("GET", `kuvo/agents/api/session/${id}/message?limit=200&order=asc`)).json?.data ?? [];
  const said = (list) => list.filter((row) => row.type === "assistant").flatMap((row) => row.content ?? []).filter((part) => part.type === "text").map((part) => part.text).join("");
  try {
    const started = await call("POST", "kuvo/sessions", { folder: work, model: { providerID: provider, id: leftModel }, approval: "askFirst" });
    assert.equal(started.status, 200, started.text);
    const id = started.json.info?.id ?? started.json.id;
    const send = (words, delivery = "steer") => call("POST", `kuvo/sessions/${id}/send`, { id: `msg_${Date.now().toString(36)}agysteer`, words, delivery });
    assert.equal((await send([
      `Run this command in the background with your own command tool, without waiting for it: \`sleep ${seconds}; echo left-running-done\``,
      "Then end your turn at once, saying only \"Left it running.\"",
      "When the command finishes, reply with exactly what it printed.",
    ].join("\n"))).status, 200);
    allow(id);
    let list = [];
    await until(async () => said(list = await rows(id)).includes("Left it running"), () => `It never left the command running: ${JSON.stringify(list).slice(-1500)}`, 300000, 1000);
    await new Promise((done) => setTimeout(done, 10000));
    const asked = Date.now();
    assert.equal((await send("What is 17 + 25? Reply with just the number.")).status, 200);
    await until(async () => said(list = await rows(id)).includes("42"), () => `The message wasn't answered: ${JSON.stringify(list).slice(-1500)}`, 90000, 1000);
    const answeredIn = Math.round((Date.now() - asked) / 1000);
    assert.equal(list.some((row) => row.type === "idle"), false, "The turn ended with the command running.");
    await until(async () => (list = await rows(id)).some((row) => row.type === "idle"), () => `It never ended: ${JSON.stringify(list).slice(-1500)}`, (leftMinutes + 5) * 60000, 5000);
    assert.equal(list.filter((row) => row.type === "idle").at(-1).outcome ?? "succeeded", "succeeded", JSON.stringify(list.slice(-2)));
    assert.match(said(list), /left-running-done/, said(list));
    console.log(`Live Antigravity steered while waiting ${leftMinutes} min on ${leftModel}: answered in ${answeredIn} s; ${JSON.stringify(said(list).trim().slice(-200))}`);
  } finally {
    allowing = false;
    await close();
  }
});

// (#5695, check of a bot on Gemini: its memory was seen written only by Claude Code bots, and no bot
// had run its sessions on Antigravity.)
test("a real bot on Antigravity writes its memory, starts a session, and hears its report", {
  skip: !(program && sourceProfile && process.env.KUVO_CONFORMANCE_AGY_BOT) && "Set KUVO_CONFORMANCE_AGY, KUVO_CONFORMANCE_AGY_PROFILE and KUVO_CONFORMANCE_AGY_BOT.",
  timeout: 900000,
}, async () => {
  const { call, listener, home, close } = await startLive((home) => {
    write(path.join(home, "bin", "bot-words.json"), fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url)));
    write(path.join(home, "run", "welcomed.json"), '{"formatVersion":1}\n');
  });
  let allowing = true;
  const allow = async (id) => {
    while (allowing) {
      for (const ask of await sessionAsks(listener, id).catch(() => [])) {
        if (ask.kind === "permission") await answerSessionAsk(listener, id, ask.id, { answer: "once" }).catch(() => {});
      }
      await new Promise((done) => setTimeout(done, 1000));
    }
  };
  const rows = async (id) => (await call("GET", `kuvo/agents/api/session/${id}/message?limit=200&order=asc`)).json?.data ?? [];
  const said = (list) => list.filter((row) => row.type === "assistant").flatMap((row) => row.content ?? []).filter((part) => part.type === "text").map((part) => part.text).join("");
  const idle = async (id, count, why) => {
    let list = [];
    await until(async () => (list = await rows(id)).filter((row) => row.type === "idle").length >= count, () => `${why}: ${JSON.stringify(list).slice(-1500)}`, 300000, 2000);
    return list;
  };
  try {
    const made = await call("POST", "kuvo/bots", { name: "Gemini Lead", model: { providerID: provider, id: modelId }, request: "agy-live-bot" });
    assert.equal(made.status, 201, made.text);
    const bot = made.json.bot;
    allow(bot.session);
    await idle(bot.session, 1, "The bot never greeted you");
    const send = (words) => call("POST", `kuvo/sessions/${bot.session}/send`, { id: `msg_${Date.now().toString(36)}agybot`, words, delivery: "steer" });
    assert.equal((await send("Remember this for later, in your memory: the release codename is TEAL-HERON. Then reply with just OK.")).status, 200);
    await idle(bot.session, 2, "It never answered the codename");
    const memories = [];
    const look = (folder) => { for (const entry of fs.readdirSync(folder, { withFileTypes: true })) { const at = path.join(folder, entry.name); if (entry.isDirectory()) look(at); else if (/\.md$/.test(entry.name)) memories.push([at, fs.readFileSync(at, "utf8")]); } };
    look(path.join(home, "bots"));
    const tools = (await rows(bot.session)).filter((row) => row.type === "assistant").flatMap((row) => row.content ?? []).filter((part) => part.type === "tool").map((part) => [part.name, part.state?.status, JSON.stringify(part.state?.input ?? {}).slice(0, 200)]);
    console.log(`Live bot memory: ${JSON.stringify(memories.filter(([, text]) => text.includes("TEAL-HERON")).map(([at]) => at))}; tools ${JSON.stringify(tools)}`);
    assert.ok(memories.some(([at, text]) => /MEMORY\.md$|\/memory\//.test(at) && text.includes("TEAL-HERON")), `It didn't write its memory: ${JSON.stringify(memories.map(([at]) => at))} ${JSON.stringify(tools)}`);

    assert.equal((await send(`Start a session with Kuvo's start_session tool, on the model {"providerID":"${provider}","id":"${modelId}"}, titled "Parser", with this task: "Reply with exactly PARSER-OK and nothing else." Don't wait for it: end your turn, saying "Started."; you'll be told when it finishes. When you are, reply with exactly what it reported.`)).status, 200);
    let list = [];
    await until(async () => said(list = await rows(bot.session)).includes("PARSER-OK"), () => `The bot never heard the report: ${JSON.stringify(list).slice(-2500)}`, 600000, 3000);
    const woken = list.filter((row) => row.type === "user").map((row) => row.text ?? "").find((text) => text.includes("[Session finished]"));
    assert.ok(woken, `It wasn't woken with the report: ${JSON.stringify(list.filter((row) => row.type === "user").map((row) => (row.text ?? "").slice(0, 200)))}`);
    console.log(`Live bot on ${modelId}: woken with ${JSON.stringify(woken.slice(0, 300))}; said ${JSON.stringify(said(list).slice(-200))}`);
  } finally {
    allowing = false;
    await close();
  }
});
