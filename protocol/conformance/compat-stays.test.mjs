// What a box keeps serving while a Mac from before 1.0 still connects ("stays" in
// protocol/compat-kinds.txt), against the stand-in engine.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { DatabaseSync } from "node:sqlite";
import { firstTold, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { stopFixtureHolders, stopPids } from "./claude.mjs";
import { installOpenCode, openCodeDatabase, openCodeEnv, opencodePid } from "./opencode-model.mjs";

// Never find OpenCode (or another coding agent) on this computer's real PATH.
const pinned = process.env.KUVO_CONFORMANCE_OPENCODE;
function ownEnv(folder) {
  const system = process.platform === "win32" ? path.join(process.env.SystemRoot, "System32") : "/usr/bin:/bin";
  return { ...openCodeEnv(folder, { PATH: system }), KUVO_DEMO_OPENCODE_AUTH: path.join(folder, "opencode-auth.json"),
    OPENCODE_DISABLE_MODELS_FETCH: "1" };
}

test("Use on a found key says when OpenCode is not installed", { timeout: 30000 }, async t => {
  const { computer } = await bench(t);
  const here = await computer("NoOpenCode", undefined, ownEnv);
  write(here.env.KUVO_DEMO_OPENCODE_AUTH, JSON.stringify({ openai: { type: "api", key: "sk-fixture" } }));
  const ask = here.connect(await here.start().ready());
  const found = await ask("GET", "kuvo/accounts/found");
  assert.equal(found.status, 200, found.text);
  assert.ok(found.json.opencode.some(row => row.id === "opencode:openai"));
  const used = await ask("POST", "kuvo/accounts/found/use", { id: "opencode:openai" });
  assert.equal(used.status, 503, used.text);
  assert.match(used.json.message, /OpenCode isn.t installed on this computer/);
  assert.equal(opencodePid(here.home), undefined);
});

// box/test/found.test.ts's scenarios at the route.
test("0.7's first launch finds OpenCode keys and sign-ins and uses a key in native OpenCode", { timeout: 60000 }, async t => {
  const { computer } = await bench(t);
  const here = await computer("Studio", undefined, ownEnv);
  write(here.env.KUVO_DEMO_OPENCODE_AUTH, JSON.stringify({
    openai: { type: "api", key: "sk-fixture", metadata: { org: "fixture" } },
    anthropic: { type: "oauth", refresh: "refresh-fixture", access: "a" },
    "https://example.com/": { type: "wellknown", key: "k", token: "t" },
    broken: "nothing",
  }));
  here.engine.integrations = [
    { id: "anthropic", name: "Anthropic", connections: [{ type: "credential", status: { status: "connected" } }] },
    { id: "openai", name: "OpenAI", connections: [{ type: "env", name: "OPENAI_API_KEY" }] },
    { id: "google", name: "Google", connections: [{ type: "credential", status: { status: "needs_auth" } }] },
  ];
  const root = path.dirname(here.env.HOME);
  if (pinned) installOpenCode(root, here.home, pinned);
  const started = here.start();
  const ask = here.connect(await started.ready());
  try {
    assert.ok((await ask("GET", "kuvo/info")).json.features.includes("accounts.found"));
    const found = await ask("GET", "kuvo/accounts/found");
    assert.equal(found.status, 200, found.text);
    const { agents, opencode, shell, connected, unread = [] } = found.json;
    assert.deepEqual(opencode, [
      { id: "opencode:anthropic", integrationID: "anthropic", name: "Anthropic", kind: "signIn", connected: true },
      { id: "opencode:openai", integrationID: "openai", name: "OpenAI", kind: "key", connected: false },
    ]);
    assert.deepEqual(shell, [{ integrationID: "openai", name: "OpenAI", variable: "OPENAI_API_KEY" }]);
    assert.deepEqual(connected, ["anthropic"]);
    assert.equal(unread.includes("engine"), false);
    // The coding agents are read where they run; none read is said, never taken for none signed in.
    assert.ok(Array.isArray(agents) && (!unread.includes("agents") || agents.length === 0), JSON.stringify(found.json));
    for (const agent of agents) assert.deepEqual(Object.keys(agent).filter(key => key !== "label").sort(), ["id", "installed", "name", "shortName", "signedIn"]);

    const use = id => ask("POST", "kuvo/accounts/found/use", id === undefined ? {} : { id });
    assert.equal((await use()).status, 400);
    assert.deepEqual([(await use("opencode:gone")).status, (await use("opencode:anthropic")).status], [404, 409]);
    assert.equal((await use("opencode:anthropic")).json.message, "This is a sign-in, not a key: sign in to it here instead.");
    if (!pinned) return t.diagnostic("Set KUVO_CONFORMANCE_OPENCODE to bring a key into the computer’s own OpenCode.");
    // Brought over as you asked: OpenCode starts for it, and says it's signed in.
    const used = await use("opencode:openai");
    assert.equal(used.status, 200, used.text);
    assert.ok(!used.text.includes("sk-fixture"), "Use must not return the key.");
    let now;
    await until(async () => (now = (await ask("GET", "kuvo/accounts/found")).json).opencode?.find(each => each.id === "opencode:openai")?.connected,
      () => `OpenAI never showed as connected: ${JSON.stringify(now)}`, 30000, 250);
    // Brought over already (a second tap): once is enough. Never replace a
    // current native sign-in with a legacy key, even if the old file changes.
    assert.equal((await use("opencode:openai")).status, 200);
    write(here.env.KUVO_DEMO_OPENCODE_AUTH, JSON.stringify({ openai: { type: "api", key: "sk-other-fixture" } }));
    assert.equal((await use("opencode:openai")).status, 200);
    // Both Terminal and Kuvo use this database, not the retired private engine.
    const db = new DatabaseSync(openCodeDatabase(root, here.home), { readOnly: true });
    try {
      const rows = db.prepare("SELECT value, active FROM credential WHERE integration_id = ?").all("openai");
      assert.equal(rows.length, 1, "Repeated Use must not add another credential.");
      assert.equal(rows[0].active, 1);
      assert.deepEqual(JSON.parse(rows[0].value), { type: "key", key: "sk-fixture", metadata: { org: "fixture" } });
    } finally { db.close(); }
    assert.equal(JSON.stringify((await ask("GET", "kuvo/accounts/found")).json).includes("sk-fixture"), false);
    fs.rmSync(here.env.KUVO_DEMO_OPENCODE_AUTH);
    assert.deepEqual((await ask("GET", "kuvo/accounts/found")).json.opencode, []);
  } finally {
    const server = opencodePid(here.home);
    await started.stop();
    if (server) await stopPids([server]);
    await stopFixtureHolders(here.home);
  }
});

// bridge.test.js's Start for an engine an older Mac stopped: kuvo/info says it's stopped, the
// engine's routes say so, Start (no Stop) takes it up again.
test("an engine a 0.7 Mac's Stop left down is said to be stopped until Start", { timeout: 60000, skip: process.platform === "win32" && "The 0.7 Mac's Stop is its shell keeper's." }, async t => {
  const { computer } = await bench(t);
  const here = await computer("Lab");
  const run = path.join(here.home, "run"), said = path.join(run, "box-said");
  fs.rmSync(path.join(run, "engine.json"));
  write(path.join(run, "stopped"), "");
  write(path.join(run, "launch.env"), "PATH=/usr/bin:/bin\n");
  // Something to start: the launcher a Mac's start put there, and the installed engine.
  const pin = JSON.parse(fs.readFileSync(new URL("../../box/resources/shared/engine-pin.json", import.meta.url), "utf8")).version;
  write(path.join(here.home, "engine", pin, "opencode"), "#!/bin/sh\nexit 1\n", { mode: 0o700 });
  write(path.join(here.home, "bin/kuvo-launch"), "#!/bin/sh\n", { mode: 0o700 });
  write(path.join(here.home, "bin/kuvo-start"), `#!/bin/sh\necho "\${1:-box}" >>"${said}"\n[ "$1" = start ] && rm -f "${path.join(run, "stopped")}"\nexit 0\n`, { mode: 0o700 });
  const ask = here.connect(await here.start().ready());
  const info = (await ask("GET", "kuvo/info")).json;
  assert.deepEqual([info.running, info.stopped], [false, true], JSON.stringify(info));
  // (The Rust box has no engine conversations a stopped engine would refuse a message for: its
  // conversations are the coding agents', OpenCode's starting it for themselves.)
  assert.equal((await ask("POST", "kuvo/engine/stop")).status !== 200, true);
  assert.equal((await ask("GET", "kuvo/engine/start")).status, 405);
  assert.equal((await ask("POST", "kuvo/engine/start")).status, 202);
  await until(() => !fs.existsSync(path.join(run, "stopped")), "Start didn't take the older Mac's Stop away");
  assert.equal((await ask("GET", "kuvo/info")).json.stopped, false);
});

// A 0.7 Mac writes a message's blocks itself (`text`, no `words`): it reaches the agent as
// written, with the parts clients draw it by kept beside it.
test("a message a 0.7 Mac wrote the blocks of itself keeps its parts", { timeout: 45000 }, async t => {
  const { request } = await import("./adapter.mjs");
  const { computer } = await bench(t, { agents: true });
  const here = await computer("own-envelope");
  const target = "ses_ownEnvelope";
  here.agents.seed(target, { title: "Own envelope", directory: here.home });
  const record = await here.start().ready();
  const add = body => request(record, "POST", `kuvo/sessions/${target}/queue/add`, body, { "x-kuvo-from": "app" });
  const text = "After this\n\n<from-widget>\nThe user sent this from a widget shown in this conversation (show_widget), titled:\nPlans\n</from-widget>";
  const own = await add({ id: "msg_own", text, delivery: "steer" });
  assert.equal(own.status, 200, own.text);
  // (As a conversation's first, behind the Work Queue's line (f078275de).)
  await until(() => here.agents.prompts().includes(firstTold(text)), () => `It never heard it as written: ${JSON.stringify(here.agents.prompts())}`, 20000, 100);
  // Kept as written, with the parts clients draw it by beside it; a plain one has none.
  const plain = await add({ id: "msg_plain", text: "Just words" });
  assert.equal(plain.status, 200, plain.text);
  const users = await until(async () => {
    const rows = (await here.agents.rows(record, target)).filter(row => row.type === "user");
    return rows.length === 2 && rows;
  }, "Both messages never showed.", 20000, 100);
  assert.deepEqual(users.map(row => [row.id, row.text, row.metadata?.kuvo?.parts]),
    [["msg_own", text, { words: "After this", widget: "Plans" }], ["msg_plain", "Just words", undefined]]);
});
