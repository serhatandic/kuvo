// A real Haiku conversation, isolated from the signed-in computer's configuration and history.
// The copied credentials are read-only; no token refresh is needed for a two-message proof.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, isolatedEnv, localRelay, privateHome, request, scratch, startBox, until, write } from "./adapter.mjs";
import { headers, heldClaude, seedSession, stopFixtureHolders, texts, transcript } from "./claude.mjs";

const program = process.env.KUVO_CONFORMANCE_CLAUDE;
const credentialsFile = process.env.KUVO_CONFORMANCE_CLAUDE_CREDENTIALS;
const accountFile = process.env.KUVO_CONFORMANCE_CLAUDE_ACCOUNT;
const binary = boxBinary();
const digest = file => createHash("sha256").update(fs.readFileSync(file)).digest("hex");
const alive = pid => { try { process.kill(pid, 0); return true; } catch { return false; } };

test("Haiku resumes its real conversation after the idle process ends", {
  skip: (!(program && credentialsFile && accountFile) && "Set the isolated Claude live test inputs.")
    || (binary.typescript && "The reference has no short idle setting on its binary boundary.")
    || (process.platform === "win32" && "The live launcher is run on Unix."),
  timeout: 240000,
}, async () => {
  const root = fs.realpathSync(scratch()), home = path.join(root, "box"), project = path.join(root, "project");
  const relay = await localRelay();
  let resident, copiedCredentials;
  const originals = [credentialsFile, accountFile].map(digest);
  try {
    privateHome(home);
    fs.mkdirSync(project);
    const base = isolatedEnv(root), config = path.join(base.HOME, ".claude");
    fs.mkdirSync(config, { recursive: true, mode: 0o700 });
    const credentials = copiedCredentials = path.join(config, ".credentials.json");
    fs.copyFileSync(credentialsFile, credentials);
    fs.chmodSync(credentials, 0o400);
    const account = JSON.parse(fs.readFileSync(accountFile, "utf8")).oauthAccount;
    fs.writeFileSync(path.join(config, ".claude.json"), JSON.stringify({ oauthAccount: account }), { mode: 0o400 });
    const bin = path.join(base.HOME, ".local", "bin");
    fs.mkdirSync(bin, { recursive: true });
    fs.writeFileSync(path.join(bin, "claude"), `#!/bin/sh\nexec "${program}" "$@"\n`, { mode: 0o755 });
    const env = { ...base, CLAUDE_CONFIG_DIR: config, KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_AGENT_IDLE_MS: "3000", KUVO_SANDBOX: "off", PATH: [bin, "/usr/bin:/bin"].join(path.delimiter) };
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    const id = "ses_liveIdle", route = `kuvo/agents/api/session/${id}`;
    seedSession(home, id, { directory: project, model: "haiku" });
    resident = startBox({ binary, home, env, relay });
    const listener = await resident.ready();
    const send = async (message, text) => {
      const answer = await request(listener, "POST", route + "/prompt", { id: message, text }, headers, 60000);
      assert.equal(answer.status, 200, answer.text);
    };
    let latest = [];
    const diagnostics = why => `${why}\nTranscript: ${JSON.stringify(latest)}\nResident: ${resident.log()}`;
    const waitHolder = count => until(async () => {
      const held = heldClaude(home, id);
      if (held) return held;
      latest = await transcript(listener, route);
      if (latest.filter(row => row.type === "idle").length >= count)
        throw new Error(diagnostics("Haiku's turn ended without a held process."));
    }, () => diagnostics("Haiku's process never started."), 60000);
    const ended = count => until(async () => {
      latest = await transcript(listener, route);
      return latest.filter(row => row.type === "idle").length === count && latest;
    }, () => diagnostics("Haiku's turn did not finish."), 100000);
    const state = () => JSON.parse(fs.readFileSync(path.join(home, "agents/sessions", id, "agent.json"), "utf8")).threads["claude-code"].state;
    await send("msg_idleLive1", "Remember the word KESTREL-729. Reply with only the word KESTREL-729.");
    const first = await waitHolder(1);
    const firstRows = await ended(1);
    assert.equal(firstRows.at(-1).outcome, "succeeded", diagnostics("Haiku's first turn failed."));
    assert.match(texts(firstRows).join(""), /KESTREL-729/i);
    const native = state().claudeSession;
    assert.match(native, /^[a-f0-9-]{36}$/i);
    await until(() => !alive(first.child) && !heldClaude(home, id), "Haiku stayed running while idle.", 15000);
    await send("msg_idleLive2", "Repeat the word I asked you to remember. Reply with only that word.");
    const second = await waitHolder(2);
    assert.notEqual(second.child, first.child);
    const rows = await ended(2);
    assert.match(texts(rows).at(-1), /KESTREL-729/i);
    assert.equal(rows.at(-1).outcome, "succeeded");
    assert.equal(state().claudeSession, native);
  } finally {
    try {
      await resident?.stop();
      await stopFixtureHolders(home);
      await relay.close();
      if (copiedCredentials && fs.existsSync(copiedCredentials))
        assert.ok(digest(copiedCredentials) === originals[0], "The isolated credential copy changed.");
    } finally {
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
      assert.ok([credentialsFile, accountFile].every((file, index) => digest(file) === originals[index]), "An original sign-in file changed during the run.");
    }
  }
});
