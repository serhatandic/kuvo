// A real one-off model answer in a private, read-only copied sign-in.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, isolatedEnv, localRelay, privateHome, request, scratch, startBox, until, write } from "./adapter.mjs";
import { headers, stopFixtureHolders, transcript } from "./claude.mjs";
import { provider, seedCodexSession } from "./codex.mjs";

const program = process.env.KUVO_CONFORMANCE_CODEX;
const signIn = process.env.KUVO_CONFORMANCE_CODEX_AUTH;
// A cold Rust catalog reads Codex's existing model metadata, not a new app-server.
const modelCache = process.env.KUVO_CONFORMANCE_CODEX_CACHE;
const binary = boxBinary();

test("GPT-6-Luna answers a side question from a saved conversation without writing a parent turn", {
  skip: (!(program && signIn) && "Set KUVO_CONFORMANCE_CODEX and KUVO_CONFORMANCE_CODEX_AUTH to the isolated live test inputs.")
    || (binary.typescript && "The live verification exercises the Rust one-off adapter.")
    || (process.platform === "win32" && "The live launcher is run on Unix."), timeout: 240000,
}, async () => {
  const root = fs.realpathSync(scratch());
  const home = path.join(root, "box"), project = path.join(root, "project");
  const relay = await localRelay();
  let resident;
  try {
    privateHome(home);
    fs.mkdirSync(project);
    const base = isolatedEnv(root);
    const codexHome = path.join(base.HOME, ".codex");
    fs.mkdirSync(codexHome, { recursive: true, mode: 0o700 });
    const own = path.join(codexHome, "auth.json");
    fs.copyFileSync(signIn, own);
    fs.chmodSync(own, 0o400);
    if (modelCache) fs.copyFileSync(modelCache, path.join(codexHome, "models_cache.json"));
    const bin = path.join(base.HOME, ".local", "bin");
    fs.mkdirSync(bin, { recursive: true });
    fs.writeFileSync(path.join(bin, "codex"), `#!/bin/sh\nexec "${program}" "$@"\n`, { mode: 0o755 });
    const env = { ...base, CODEX_HOME: codexHome, KUVO_TEST_PATH_ONLY: "1", KUVO_SANDBOX: "off", PATH: [bin, "/usr/bin:/bin"].join(path.delimiter) };
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    resident = startBox({ binary, home, env, relay });
    const listener = await resident.ready();
    const offered = await request(listener, "GET", "kuvo/models/offered?refresh=1", undefined, headers, 90000);
    assert.equal(offered.status, 200, offered.text);
    const codexModels = offered.json.models.filter(model => model.providerID === provider || model.providerID?.startsWith(provider + "@"));
    const luna = codexModels.find(model => /gpt-6-luna/i.test(model.id) || /gpt-6-luna/i.test(model.name ?? ""));
    assert.ok(luna, "The permitted GPT-6-Luna model isn't offered: " + JSON.stringify(codexModels.map(model => ({ id: model.id, name: model.name }))));
    const id = "ses_sideLive", route = `kuvo/agents/api/session/${id}`, btw = `kuvo/agents/api/kuvo/btw/${id}`;
    seedCodexSession(home, id, { directory: project, model: luna.id });
    write(path.join(home, "agents/sessions", id, "messages.json"), JSON.stringify([{ type: "user", id: "msg_saved", text: "The project codename for this conversation is VIOLET-42.", time: { created: 1 } }]));
    const before = await transcript(listener, route);
    const asked = await request(listener, "POST", btw, { question: "What is the exact project codename in the preceding conversation? Answer with only the codename." }, headers, 60000);
    assert.equal(asked.status, 200, asked.text);
    const answer = await until(async () => {
      const threads = await request(listener, "GET", btw + "/threads", undefined, headers);
      const question = threads.json.threads?.[0]?.questions?.[0];
      return question && question.state !== "answering" && question;
    }, () => "The live answer did not finish: " + resident.log(), 180000);
    assert.equal(answer.state, "answered", JSON.stringify(answer));
    assert.match(answer.answer, /VIOLET-42/i);
    assert.deepEqual(await transcript(listener, route), before);
  } finally {
    await resident?.stop();
    await stopFixtureHolders(home);
    await relay.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  }
});

const claude = process.env.KUVO_CONFORMANCE_CLAUDE;
const claudeCredentials = process.env.KUVO_CONFORMANCE_CLAUDE_CREDENTIALS;
const claudeAccount = process.env.KUVO_CONFORMANCE_CLAUDE_ACCOUNT;

test("Haiku 5.5 answers a saved conversation's side question without writing a native turn", {
  skip: (!(claude && claudeCredentials && claudeAccount) && "Set the isolated live Claude test inputs.")
    || (binary.typescript && "The live verification exercises the Rust one-off adapter.")
    || (process.platform === "win32" && "The live launcher is run on Unix."), timeout: 240000,
}, async () => {
  const root = fs.realpathSync(scratch()), home = path.join(root, "box"), project = path.join(root, "project");
  const relay = await localRelay();
  let resident;
  try {
    privateHome(home);
    fs.mkdirSync(project);
    const base = isolatedEnv(root);
    const config = path.join(base.HOME, ".claude");
    fs.mkdirSync(config, { recursive: true, mode: 0o700 });
    const credentials = path.join(config, ".credentials.json");
    fs.copyFileSync(claudeCredentials, credentials);
    fs.chmodSync(credentials, 0o400);
    // No project settings, extensions, permissions or history accompany the account.
    const account = JSON.parse(fs.readFileSync(claudeAccount, "utf8")).oauthAccount;
    fs.writeFileSync(path.join(config, ".claude.json"), JSON.stringify({ oauthAccount: account }), { mode: 0o400 });
    const bin = path.join(base.HOME, ".local", "bin");
    fs.mkdirSync(bin, { recursive: true });
    fs.writeFileSync(path.join(bin, "claude"), `#!/bin/sh\nexec "${claude}" "$@"\n`, { mode: 0o755 });
    const env = { ...base, CLAUDE_CONFIG_DIR: config, KUVO_TEST_PATH_ONLY: "1", KUVO_SANDBOX: "off", PATH: [bin, "/usr/bin:/bin"].join(path.delimiter) };
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    const id = "ses_sideHaiku", route = `kuvo/agents/api/session/${id}`, btw = `kuvo/agents/api/kuvo/btw/${id}`;
    const { seedSession } = await import("./claude.mjs");
    seedSession(home, id, { directory: project, model: "haiku" });
    write(path.join(home, "agents/sessions", id, "messages.json"), JSON.stringify([{ type: "user", id: "msg_saved", text: "The project codename for this conversation is VIOLET-42.", time: { created: 1 } }]));
    resident = startBox({ binary, home, env, relay });
    const listener = await resident.ready();
    const before = await transcript(listener, route);
    const nativeRows = () => fs.existsSync(path.join(config, "projects"))
      ? fs.readdirSync(path.join(config, "projects"), { recursive: true }).filter(name => name.endsWith(".jsonl")).sort() : [];
    const nativeBefore = nativeRows();
    const asked = await request(listener, "POST", btw, { question: "What is the exact project codename in the preceding conversation? Answer with only the codename." }, headers, 60000);
    assert.equal(asked.status, 200, asked.text);
    const answer = await until(async () => {
      const threads = await request(listener, "GET", btw + "/threads", undefined, headers);
      const question = threads.json.threads?.[0]?.questions?.[0];
      return question && question.state !== "answering" && question;
    }, () => "The live answer did not finish: " + resident.log(), 180000);
    assert.equal(answer.state, "answered", JSON.stringify(answer));
    assert.match(answer.answer, /VIOLET-42/i);
    assert.deepEqual(await transcript(listener, route), before);
    assert.deepEqual(nativeRows(), nativeBefore, "A side answer should not save a native conversation transcript.");
  } finally {
    await resident?.stop();
    await stopFixtureHolders(home);
    await relay.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  }
});
