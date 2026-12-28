// Accounts and Updates in Settings are one page for all of a person's computers: on two and three
// real boxes, one of them away, with a coding agent whose accounts, versions and updates are scripted
// (`codex.mjs`) and npm's registry (`stand-ins/npm-registry.mjs`).
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { stopPids } from "./claude.mjs";
import { agentsOn } from "./acp.mjs";
import { seedClaudeAuth, standInClaude } from "./stand-ins/claude-stand-in.mjs";
import { seedCursorAuth, writeStandInCursorSdk, resolveCursorBun } from "./cursor.mjs";
import { seedCodexAuth, standInCodex } from "./codex.mjs";
import { opencodePid, standInOpenCode } from "./opencode-model.mjs";
import { registry } from "./stand-ins/npm-registry.mjs";

const app = { "x-kuvo-from": "app" };
const slow = 60000;
const you = "account-codex-you@example.test-plan";

/** A computer's Codex, signed in as `signedIn` says, at `version`. */
const codex = (signedIn, version = "0.1.0") => folder => {
  const root = path.join(folder, "account");
  standInCodex(root, { signedIn });
  write(path.join(root, "codex-version"), version);
  return { CODEX_HOME: path.join(root, ".codex"), KUVO_CODEX_ROOT: root };
};
/** GitHub CLI there, never signed in: it notes each time it's started. Its device sign-in ends once `complete` is there. */
const github = folder => {
  const bin = path.join(folder, "github"), account = path.join(bin, "account");
  const windows = process.platform === "win32";
  write(path.join(bin, "gh.cjs"), `
    const fs = require("node:fs"), path = require("node:path"), args = process.argv.slice(2);
    fs.appendFileSync(process.env.KUVO_TEST_GH_STARTED, args.join(" ") + "\\n");
    const hosts = path.join(process.env.GH_CONFIG_DIR, "hosts.yml");
    if (args[0] === "auth" && args[1] === "status") process.exit(fs.existsSync(hosts) && fs.readFileSync(hosts, "utf8").includes("github.com:") ? 0 : 1);
    if (args[0] !== "auth" || args[1] !== "login") process.exit(1);
    process.stderr.write("One-time code: ABCD-1234\\nhttps://github.com/login/device\\n");
    setInterval(() => {
      if (!fs.existsSync(path.join(__dirname, "complete"))) return;
      fs.mkdirSync(path.dirname(hosts), { recursive: true });
      fs.writeFileSync(hosts, "github.com:\\n    user: you\\n");
      process.exit(0);
    }, 50);
  `);
  write(path.join(bin, windows ? "gh.cmd" : "gh"), windows
    ? '@echo off\r\n"%KUVO_TEST_GH_NODE%" "%~dp0gh.cjs" %*\r\n'
    : '#!/bin/sh\nexec "$KUVO_TEST_GH_NODE" "$(dirname "$0")/gh.cjs" "$@"\n', { mode: 0o700 });
  return { PATH: bin + path.delimiter + (process.env.PATH ?? ""), KUVO_TEST_GH_STARTED: path.join(bin, "started"), KUVO_TEST_GH_NODE: process.execPath,
    GH_CONFIG_DIR: account, GH_TOKEN: "", GITHUB_TOKEN: "" };
};
const heard = (computer, what) => {
  const file = path.join(computer.env.HOME, "codex-heard.jsonl");
  return fs.existsSync(file) ? fs.readFileSync(file, "utf8").split("\n").filter(Boolean).map(line => JSON.parse(line)).filter(line => line[what]).length : 0;
};

async function rowsOf(ask, section) {
  const page = await ask("GET", "kuvo/settings/" + section, undefined, app, 30000);
  assert.equal(page.status, 200, page.text);
  return page.json.groups.flatMap(group => group.rows);
}
const rowOf = async (ask, section, id) => (await rowsOf(ask, section)).find(row => row.id === id);
const button = (row, id) => row.actions?.find(action => action.id === id);

/** The page's row `id`, once `is` holds for it (none: once it's there). */
async function shows(ask, section, id, words, is = Boolean, within = slow) {
  let rows;
  return until(async () => {
    rows = await rowsOf(ask, section);
    const row = rows.find(row => row.id === id);
    return row && is(row) && row;
  }, () => words + "\n" + JSON.stringify(rows, null, 1), within, 200);
}
const gone = (ask, section, id, words) => until(async () => !(await rowOf(ask, section, id)), words, slow, 200);

async function presses(ask, section, row, action) {
  const done = await ask("POST", `kuvo/settings/${section}/${encodeURIComponent(row.id)}/${action}`, { was: row.revision }, app, 60000);
  assert.equal(done.status, 200, done.text);
}
async function chooses(ask, id, value) {
  const { revision } = await rowOf(ask, "updates", id);
  const changed = await ask("PATCH", "kuvo/settings/updates", { row: id, value, was: revision }, app);
  assert.equal(changed.status, 200, changed.text);
}

/** Joins `computer` to `main`'s setup and starts it. */
async function joins(leases, main, computer) {
  const setup = (await main("GET", "kuvo/setup")).json;
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The main did not claim its relay lease.");
  const joined = await computer.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const process = computer.start();
  const ask = computer.connect(await process.ready());
  return { process, ask, key: (await ask("GET", "kuvo/setup")).json.you.key };
}

const older = process.env.KUVO_LEAD_BIN ? boxBinary(process.env.KUVO_LEAD_BIN) : undefined;
const unix = process.platform === "win32" && "The stand-in OpenCode is a Unix script.";
const section = "every-account";
const plan = ["github-copilot", "GitHub Copilot", "oauth"];

// Both residents and the relay protocol are real. OpenCode's own executable forwards to the
// fixture on this computer. Its first provider answer can take longer than a page read.
async function pair(t, providers, { reverse = false, slowStart = false, partial = false, agents = false, removed, unread = false } = {}) {
  const { computer, leases } = await bench(t);
  const laptop = await computer("Laptop", reverse ? undefined : older);
  const mini = await computer("mini-local", reverse ? older : undefined);
  for (const box of [laptop, mini]) Object.assign(box.env, {
    PATH: "/usr/bin:/bin", KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_PRICE_FEEDS: "off",
    CODEX_HOME: path.join(box.env.HOME, ".codex"), CLAUDE_CONFIG_DIR: path.join(box.env.HOME, ".claude"),
    KUVO_TEST_NPM_REGISTRY: "http://127.0.0.1:1", KUVO_TEST_USAGE_BASE: "http://127.0.0.1:1/",
  });
  if (agents) {
    const root = mini.env.HOME;
    Object.assign(mini.env, agentsOn(mini.home, mini.env).env, { KUVO_CODEX_ROOT: root, KUVO_CURSOR_BUN: resolveCursorBun(root) });
    standInCodex(root);
    standInClaude({ root, signedIn: false });
    seedClaudeAuth(root, mini.env.CLAUDE_CONFIG_DIR);
    writeStandInCursorSdk(mini.home, root);
    seedCursorAuth(mini.home);
    if (removed) write(path.join(mini.home, "agents/removed.json"), JSON.stringify({ agents: [removed] }));
    write(path.join(mini.home, "agents/accounts.json"), JSON.stringify([{ formatVersion: 1 }, { kind: "codex", id: "second" }]));
    seedCodexAuth(path.join(mini.home, "agents/codex/accounts/second"), { type: "apiKey" });
  }
  mini.engine.integrations = providers.map(([id, name, method, count = 1]) => ({
    id, name, methods: [{ type: method, id: "device" }],
    connections: Array.from({ length: count }, (_, i) => {
      const credential = "cred_" + mini.engine.credentials.length;
      mini.engine.credentials.push({ id: credential, integrationID: id, active: !i, value: { type: method } });
      return { id: credential, type: "credential", method };
    }),
  }));
  const deleted = [];
  // OpenCode always has a model list. Without it the picker can't keep the remaining
  // providers when the server parks between changes.
  mini.engine.providers = [{ id: "opencode" }];
  mini.engine.models = [{ providerID: "opencode", id: "free", name: "Free" }];
  mini.engine.credentialDeleted = entry => deleted.push(entry.id);
  standInOpenCode(mini, `
    if (at === "/api/integration" && ${unread}) return res.writeHead(504).end();
    if (at === "/api/integration" && ${partial} && !globalThis.checked) {
      globalThis.checked = true;
      return res.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify({
        data: [{ id: "other", name: "Other", methods: [], connections: [] }],
      }));
    }
    const upstream = http.request({ hostname: "127.0.0.1", port: ${mini.engine.record.port},
      method: req.method, path: req.url, headers: req.headers }, reply => {
      res.writeHead(reply.statusCode, reply.headers); reply.pipe(res);
    });
    upstream.on("error", () => res.writeHead(502).end());
    res.on("close", () => upstream.destroy());
    if (at === "/api/integration" && ${slowStart}) {
      globalThis.ready ??= Date.now() + 1800;
      setTimeout(() => req.pipe(upstream), Math.max(0, globalThis.ready - Date.now()));
    } else req.pipe(upstream);`);
  const ask = laptop.connect(await laptop.start().ready());
  const remote = await joins(leases, ask, mini);
  t.after(async () => {
    const pid = opencodePid(mini.home);
    if (pid) await stopPids([pid]);
  });
  return { mini, ask, remote, deleted };
}

const accountOn = (row, id) => row.value?.on?.find(on => on.account === id);
async function offered(ask, id) {
  let rows;
  return until(async () => {
    rows = await rowsOf(ask, section);
    return rows.find(row => accountOn(row, id) && button(row, "signOut") && !button(row, "signOut").can?.why);
  }, () => "Sign Out never offered for " + id + ": " + JSON.stringify(rows.flatMap(row => row.value?.on ?? [])), 20000, 200);
}

for (const state of ["ready", "slow", "partially loaded", "already signed out"]) {
  test(`sign out a remote OpenCode provider when it is ${state}`, { skip: unix, timeout: 90000 }, async t => {
    const { mini, ask, remote, deleted } = await pair(t, [plan], { slowStart: state === "slow", partial: state === "partially loaded" });
    const row = await offered(ask, plan[0]);
    assert.deepEqual(row.value.on, [{ account: plan[0], computer: remote.key, side: "engine", out: "disconnect", rename: false }]);
    assert.equal(opencodePid(mini.home), undefined);
    if (state === "already signed out") {
      mini.engine.integrations[0].connections = [];
      mini.engine.credentials = [];
    }
    await presses(ask, section, row, "signOut");
    assert.deepEqual(deleted, state === "already signed out" ? [] : ["cred_0"]);
    assert.equal(mini.engine.credentials.length, 0);
    await gone(ask, section, row.id, "The laptop still lists the signed-out account.");
  });
}

test("a local sign-out joins a slow read and a repeated request does nothing", { skip: unix, timeout: 60000 }, async t => {
  const { mini, remote, deleted } = await pair(t, [plan]);
  const row = await offered(remote.ask, plan[0]);
  // While the read is held a page can show its last known list, without any actions.
  const { promise: finish, resolve } = Promise.withResolvers();
  const { promise: reading, resolve: entered } = Promise.withResolvers();
  const read = { finish, entered };
  Object.defineProperty(mini.engine, "holdIntegrationRead", { configurable: true, get: () => read, set() {} });
  const first = presses(remote.ask, section, row, "signOut");
  try {
    await Promise.race([reading, first]);
    const shown = await rowOf(remote.ask, section, row.id);
    assert.ok(shown && !button(shown, "signOut"));
    assert.deepEqual(deleted, []);
  } finally {
    delete mini.engine.holdIntegrationRead;
    resolve();
  }
  await first;
  await presses(remote.ask, section, row, "signOut");
  assert.deepEqual(deleted, ["cred_0"]);
  assert.equal(await rowOf(remote.ask, section, row.id), undefined);
});

test("the single-computer Accounts page also accepts a repeated disconnect", { skip: unix, timeout: 60000 }, async t => {
  const { remote, deleted } = await pair(t, [plan]);
  const row = await shows(remote.ask, "accounts", "account-engine-" + plan[0], "No local provider.", row => button(row, "disconnect"));
  await presses(remote.ask, "accounts", row, "disconnect");
  await presses(remote.ask, "accounts", row, "disconnect");
  assert.deepEqual(deleted, ["cred_0"]);
  assert.equal(await rowOf(remote.ask, "accounts", row.id), undefined);
});

test("the remote install action adds a removed coding agent back", { skip: unix, timeout: 60000 }, async t => {
  // Grok Build ships with Kuvo. Adding it back uses the install action without any downloads.
  const { ask, remote } = await pair(t, [plan], { agents: true, removed: "cursor" });
  const add = row => button(row, "add")?.menu.find(item => item.id === "add-cursor");
  const row = await shows(ask, section, "add-account", "No option to add the agent back.", row =>
    add(row)?.form?.fields[0].choices.some(choice => choice.id === remote.key && choice.submit === "Install"));
  const reply = await ask("POST", `kuvo/settings/${section}/add-account/add-cursor`, {
    was: add(row).form.revision, values: { computer: remote.key },
  }, app, 60000);
  assert.equal(reply.status, 200, reply.text);
  assert.equal(accountOn(await offered(ask, "cursor"), "cursor").computer, remote.key);
});

test("a replaced sign-in in the same remote slot is left alone", { skip: unix, timeout: 60000 }, async t => {
  const { mini, ask, deleted } = await pair(t, [plan]);
  const row = await offered(ask, plan[0]);
  mini.engine.integrations[0].connections[0].label = "Replacement";
  const reply = await ask("POST", `kuvo/settings/${section}/${encodeURIComponent(row.id)}/signOut`, { was: row.revision }, app);
  assert.equal(reply.status, 502);
  assert.match(reply.json.message, /sign-in changed/);
  assert.deepEqual(deleted, []);
});

test("a remote provider can still be there but no longer offer the action", { skip: unix, timeout: 60000 }, async t => {
  const { mini, ask, deleted } = await pair(t, [plan]);
  const row = await offered(ask, plan[0]);
  mini.engine.integrations[0].connections = [{ type: "env", name: "FIXTURE_KEY" }];
  mini.engine.credentials = [];
  const reply = await ask("POST", `kuvo/settings/${section}/${encodeURIComponent(row.id)}/signOut`, { was: row.revision }, app);
  assert.equal(reply.status, 502);
  assert.match(reply.json.message, /action isn’t available/);
  assert.deepEqual(deleted, []);
});

test("a failed account read leaves the sign-in alone and asks to try again", { skip: unix, timeout: 60000 }, async t => {
  const { mini, ask, deleted } = await pair(t, [plan], { unread: true });
  const row = await offered(ask, plan[0]);
  const reply = await ask("POST", `kuvo/settings/${section}/${encodeURIComponent(row.id)}/signOut`, { was: row.revision }, app, 60000);
  assert.equal(reply.status, 502);
  assert.match(reply.json.message, /still reading its accounts/);
  assert.deepEqual(deleted, []);
  assert.equal(mini.engine.credentials.length, 1);
});

const kinds = [plan, ["keyed", "Keyed", "key"], ["github-copilot-enterprise", "work.example.test", "oauth"], ["two", "Two accounts", "oauth", 2]];
for (const reverse of older ? [false, true] : [false]) {
  test("account actions across computers for every agent and provider" + (reverse ? " with the older owner" : ""), { skip: unix, timeout: 180000 }, async t => {
    const { mini, ask, remote, deleted } = await pair(t, kinds, { reverse, agents: true });
    const agents = ["claude-code", "codex-cli", "cursor", "antigravity"];
    const added = "codex-cli@second";
    const list = await remote.ask("GET", "kuvo/accounts/catalog?agents=1&deferVersions=1", undefined, app);
    assert.deepEqual(list.json.agents.map(row => row.id).sort(), [...agents, "opencode-agent", added].sort());
    const expected = [added, ...agents, ...kinds.map(([id]) => id)];
    for (const id of expected) {
      let row = await offered(ask, id);
      assert.equal(row.value.on.length, 1);
      assert.equal(row.value.on[0].computer, remote.key);
      // An invitation to sign in elsewhere acts on the empty computer, outside this account.
      const actions = row.actions.map(action => action.id).filter(id => !id.startsWith("signIn@"));
      assert.deepEqual(actions, id === added ? ["rename", "signOut"] : ["signOut"], id);
      if (actions.includes("rename")) {
        const was = button(row, "rename").form.revision;
        const renamed = await ask("POST", `kuvo/settings/${section}/${encodeURIComponent(row.id)}/rename`, { was, values: { label: "Work" } }, app);
        assert.equal(renamed.status, 200, renamed.text);
        const read = async () => (await rowsOf(ask, section)).find(row => accountOn(row, id)?.computer === remote.key);
        // The older requester can acknowledge the write before its copy catches up.
        // With today's requester, even with an older owner, the very next read must have it.
        if (older && !reverse) {
          row = await until(async () => {
            const current = await read();
            return current && button(current, "rename")?.form.fields[0].value === "Work" && current;
          }, "The older requester never saw the new name.", 20000, 200);
        } else {
          row = await read();
        }
        assert.ok(row);
        assert.equal(button(row, "rename").form.fields[0].value, "Work");
      }
      const left = mini.engine.credentials.filter(c => c.integrationID !== id);
      await presses(ask, section, row, "signOut");
      await gone(ask, section, row.id, "The signed-out row stayed for " + id);
      assert.deepEqual(mini.engine.credentials, left, id);
    }
    assert.deepEqual(deleted.sort(), ["cred_0", "cred_1", "cred_2", "cred_3", "cred_4"]);
    assert.equal(heard(mini, "logout"), 2, "each Codex account signed out once");
  });
}

/** Whether `words` are anywhere in what a computer keeps in Kuvo's folder. */
function keeps(folder, words) {
  return fs.readdirSync(folder, { recursive: true, withFileTypes: true }).some(entry => {
    if (!entry.isFile()) return false;
    try { return fs.readFileSync(path.join(entry.parentPath, entry.name)).includes(words); } catch { return false; }
  });
}

test("each account is on the page once, for three computers, also while one is away", { timeout: 300000 }, async t => {
  const npm = await registry("0.1.0");
  t.after(() => npm.close());
  const { computer, leases } = await bench(t, { agents: true });
  const [a, b, c] = [await computer("Studio", undefined, codex("chatgpt")), await computer("Lab", undefined, codex("chatgpt")), await computer("Attic", undefined, folder => ({ ...codex("apiKey")(folder), ...github(folder) }))];
  for (const each of [a, b, c]) each.env.KUVO_TEST_NPM_REGISTRY = npm.url;
  const studio = a.connect(await a.start().ready());
  const lab = await joins(leases, studio, b);
  const attic = await joins(leases, studio, c);

  // The same account of two computers is one row; the same agent with a key is another.
  const both = await shows(studio, "every-account", you, "The account isn't one row for both.", row => row.value.on.length === 2 && row.value.where?.split(", ").length === 2 && !row.value.where.includes("Attic"));
  assert.deepEqual(both.value.on.map(on => on.computer).sort(), [(await studio("GET", "kuvo/setup")).json.you.key, lab.key].sort());
  const key = (await rowsOf(studio, "every-account")).find(row => row.mark === "codex" && row.value?.on?.some(on => on.computer === attic.key));
  assert.ok(key && key.id !== you, "the key is an account of its own");
  assert.equal(key.value.where, "Attic");
  assert.equal(button(both, "signIn@" + attic.key).accountAction.computer, attic.key, "it's signed in there from here");
  // Attic told its accounts, GitHub's too, without starting GitHub CLI: nobody signed in to it there.
  assert.equal(fs.existsSync(c.env.KUVO_TEST_GH_STARTED), false, "GitHub CLI was started");
  // (Lab's own page says the same.)
  await shows(lab.ask, "every-account", you, "Lab has another page.", row => row.value.where?.split(", ").length === 2 && !row.value.where.includes("Attic"));
  assert.equal(keeps(a.home, "sk-fixture"), false, "Attic's key never comes along");

  // Attic away: what's done to its account says that it wasn't. From then on the page says it
  // doesn't answer (a minute after it couldn't be reached), and shows its account as it was.
  await attic.process.stop();
  const lost = await studio("POST", `kuvo/settings/every-account/${encodeURIComponent(key.id)}/signOut`, { was: (await rowOf(studio, "every-account", key.id)).revision }, app, 90000);
  assert.notEqual(lost.status, 200, lost.text);
  assert.match(lost.text, /Attic/);
  const away = await shows(studio, "every-account", "away-" + attic.key, "Nothing says that Attic doesn't answer.", Boolean, 120000);
  assert.match(away.title, /^Attic isn’t answering\. This is how it was .+\.$/);
  assert.equal((await rowOf(studio, "every-account", key.id)).value.where, "Attic");
  assert.equal(button(await rowOf(studio, "every-account", you), "signIn@" + attic.key).can.why, "Not answering");

  // Signed out from here, it is on both that have it.
  const out = button(await rowOf(studio, "every-account", you), "signOut");
  assert.match(out.confirm.body, /^On .+ and Lab\. /);
  await presses(studio, "every-account", await rowOf(studio, "every-account", you), "signOut");
  await gone(studio, "every-account", you, "It's still there after it was signed out.");
  assert.deepEqual([heard(a, "logout"), heard(b, "logout")], [1, 1]);
  await gone(lab.ask, "every-account", you, "Lab still shows it.");
  // Attic, back, is as it was.
  await c.start().ready();
  await gone(studio, "every-account", "away-" + attic.key, "It never says that Attic is back.");
  assert.ok(await rowOf(studio, "every-account", key.id));
});

test("how new versions are installed is chosen once for three computers, and an agent is updated on each from one", { timeout: 300000 }, async t => {
  const npm = await registry("0.2.0");
  t.after(() => npm.close());
  const { computer, leases } = await bench(t, { agents: true });
  const [a, b, c] = [await computer("Studio", undefined, codex("chatgpt")), await computer("Lab", undefined, codex("chatgpt")), await computer("Attic", undefined, codex("chatgpt", "0.2.0"))];
  for (const each of [a, b, c]) {
    if (process.platform !== "win32") standInOpenCode(each, `
  res.writeHead(200, { "content-type": "application/json" }).end('{"data":[]}');`);
    each.env.KUVO_TEST_NPM_REGISTRY = npm.url;
    // (Each looks for new versions a while after its start: here, at once.)
    each.env.KUVO_TEST_FIRST_AGENT_CHECK_MS = "0";
    write(path.join(each.env.HOME, "codex-update-to"), "0.2.0");
  }
  const studio = a.connect(await a.start().ready());
  const lab = await joins(leases, studio, b);
  const attic = await joins(leases, studio, c);

  // Nobody chose: they wait, and the one row names both that are behind.
  assert.equal((await rowOf(studio, "updates", "agent-versions")).value, "asks");
  const behind = await shows(studio, "updates", "agent-codex", "Codex's newer version isn't said for both.", row => row.value?.on?.length === 2);
  assert.equal(behind.title, "Codex 0.2.0 is out");
  assert.match(behind.line, /^You have 0\.1\.0 on .+ and Lab\.$/);
  assert.deepEqual([heard(a, "update"), heard(b, "update")], [0, 0]);
  await presses(studio, "updates", behind, "update");
  await gone(studio, "updates", "agent-codex", "Codex never updated on both.");
  assert.deepEqual([a, b, c].map(each => heard(each, "update")), [1, 1, 0]);
  assert.deepEqual([a, b, c].map(each => opencodePid(each.home)), [undefined, undefined, undefined], "Updating another agent started OpenCode");

  // Chosen on Lab, it counts on all, and each says who changed it. Attic has it once it's back.
  await attic.process.stop();
  await chooses(lab.ask, "agent-versions", "itself");
  await chooses(lab.ask, "kuvo-versions", "betas");
  const changed = await shows(studio, "updates", "agent-versions", "Lab's choice never came to Studio, or not whose it is.", row => row.value === "itself" && row.said);
  assert.match(changed.said.words, /^Lab changed this /);
  await shows(studio, "updates", "kuvo-versions", "Lab's choice of betas never came to Studio.", row => row.value === "betas");
  const back = c.connect(await c.start().ready());
  await shows(back, "updates", "agent-versions", "The choice never came to Attic.", row => row.value === "itself");
  await shows(back, "updates", "kuvo-versions", "The choice of betas never came to Attic.", row => row.value === "betas");

  // From now on a newer version comes by itself, on all three.
  for (const each of [a, b, c]) write(path.join(each.env.HOME, "codex-update-to"), "0.3.0");
  npm.said.latest = "0.3.0";
  for (const ask of [studio, lab.ask, back]) assert.equal((await ask("POST", "kuvo/agents/check-updates", {}, app, 30000)).status, 200);
  await until(() => [a, b, c].every(each => fs.readFileSync(path.join(each.env.HOME, "codex-version"), "utf8").trim() === "0.3.0"),
    () => "Codex didn't update by itself: " + [a, b, c].map(each => fs.readFileSync(path.join(each.env.HOME, "codex-version"), "utf8").trim()), slow, 200);
});

test("starting runs no agent and no GitHub CLI, and signing in to GitHub on one computer is known on the other", { timeout: 300000 }, async t => {
  const npm = await registry("0.2.0");
  t.after(() => npm.close());
  const { computer, leases } = await bench(t, { agents: true });
  const [a, b] = [await computer("Studio", undefined, codex("chatgpt")), await computer("Lab", undefined, folder => ({ ...codex("chatgpt")(folder), ...github(folder) }))];
  for (const each of [a, b]) each.env.KUVO_TEST_NPM_REGISTRY = npm.url;
  const gh = path.dirname(b.env.KUVO_TEST_GH_STARTED), hosts = path.join(b.env.GH_CONFIG_DIR, "hosts.yml");
  const started = () => ({
    codex: [a, b].map(each => { const file = path.join(each.env.HOME, "codex-heard.jsonl"); return fs.existsSync(file) ? fs.readFileSync(file, "utf8") : ""; }),
    gh: fs.existsSync(b.env.KUVO_TEST_GH_STARTED) ? fs.readFileSync(b.env.KUVO_TEST_GH_STARTED, "utf8") : "",
    npm: npm.asked.length,
  });
  const nothing = { codex: ["", ""], gh: "", npm: 0 };
  const studio = a.connect(await a.start().ready());
  let lab = await joins(leases, studio, b);
  const mine = async () => (await rowsOf(studio, "every-account")).find(row => /GitHub/.test(row.title ?? "") && row.value?.on?.some(on => on.computer === lab.key));

  // Its Codex is on the other's page by what its files say. Nothing was run or asked for that.
  const told = "Lab's accounts never came to Studio.";
  await until(async () => (await studio("GET", "kuvo/setup")).json.computers.some(each => each.key === lab.key), told);
  await new Promise(resolve => setTimeout(resolve, 4000));
  assert.deepEqual(started(), nothing);

  await shows(studio, "every-account", you, told, row => row.value.on.length === 2);
  assert.equal(await mine(), undefined);
  // Which models Lab's Codex has is told once somebody looks there (as a new session's model for Lab is picked).
  const models = () => fs.globSync(path.join(a.home, "run/peers/*/models-v1.json")).flatMap(file => JSON.parse(fs.readFileSync(file, "utf8")).catalog.offered.models)
    .filter(model => model.providerID === "codex-cli").map(model => model.id);
  assert.deepEqual(models(), []);
  const picker = await lab.ask("GET", "kuvo/models/offered", undefined, app, 30000);
  assert.equal(picker.status, 200, picker.text);
  await until(() => models().includes("gpt-test"), "Studio never heard which models Lab's Codex has.", slow, 200);
  // (Its version was read for the page.)
  assert.equal(heard(a, "argv"), 0, "Studio's Codex was started for them");
  const client = { ...app, "x-kuvo-sign-in-client": "a".repeat(32) };
  const oauth = "api/integration/github-work-queue/connect/oauth";
  const begun = await lab.ask("POST", oauth, { methodID: "device" }, client);
  assert.equal(begun.status, 200, begun.text);
  write(path.join(gh, "complete"), "");
  await until(mine, "Studio never heard that Lab is signed in to GitHub.", slow, 200);

  // Started again, both know it still, and neither ran anything to.
  await lab.process.stop();
  for (const file of [b.env.KUVO_TEST_GH_STARTED, ...[a, b].map(each => path.join(each.env.HOME, "codex-heard.jsonl"))]) fs.rmSync(file, { force: true });
  npm.asked.length = 0;
  const again = b.start();
  lab = { ...lab, process: again, ask: b.connect(await again.ready()) };
  await new Promise(resolve => setTimeout(resolve, 4000));
  assert.deepEqual({ ...started(), codex: started().codex[1], npm: 0 }, { codex: "", gh: "", npm: 0 });
  assert.ok(await mine(), "Lab forgot its GitHub sign-in");
  assert.ok(models().includes("gpt-test"), "Studio forgot Lab's models");

  // Signed out in a terminal there.
  write(hosts, "{}\n");
  await until(async () => !(await mine()), "Studio never heard that Lab signed out of GitHub.", slow, 200);
  assert.equal(started().gh, "");
});
