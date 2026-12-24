// Accounts and Updates in Settings are one page for all of a person's computers: on two and three
// real boxes, one of them away, with a coding agent whose accounts, versions and updates are scripted
// (`codex.mjs`) and npm's registry (`stand-ins/npm-registry.mjs`).
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { standInCodex } from "./codex.mjs";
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
/** GitHub CLI there, never signed in: it notes each time it's started. */
const github = folder => {
  const bin = path.join(folder, "github");
  const windows = process.platform === "win32";
  write(path.join(bin, windows ? "gh.cmd" : "gh"), windows
    ? '@echo off\r\necho %* >> "%KUVO_TEST_GH_STARTED%"\r\nexit /b 1\r\n'
    : '#!/bin/sh\necho "$@" >> "$KUVO_TEST_GH_STARTED"\nexit 1\n', { mode: 0o700 });
  return { PATH: bin + path.delimiter + (process.env.PATH ?? ""), KUVO_TEST_GH_STARTED: path.join(bin, "started"),
    GH_CONFIG_DIR: path.join(bin, "account"), GH_TOKEN: "", GITHUB_TOKEN: "" };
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
  const both = await shows(studio, "every-account", you, "The account isn't one row for both.", row => row.value.on.length === 2 && row.value.where === "Not on Attic");
  assert.deepEqual(both.value.on.map(on => on.computer).sort(), [(await studio("GET", "kuvo/setup")).json.you.key, lab.key].sort());
  const key = (await rowsOf(studio, "every-account")).find(row => row.mark === "codex" && row.value?.on?.some(on => on.computer === attic.key));
  assert.ok(key && key.id !== you, "the key is an account of its own");
  assert.equal(key.value.where, "Only on Attic");
  assert.equal(button(both, "signIn@" + attic.key).accountAction.computer, attic.key, "it's signed in there from here");
  // Attic told its accounts, GitHub's too, without starting GitHub CLI: nobody signed in to it there.
  assert.equal(fs.existsSync(c.env.KUVO_TEST_GH_STARTED), false, "GitHub CLI was started");
  // (Lab's own page says the same.)
  await shows(lab.ask, "every-account", you, "Lab has another page.", row => row.value.where === "Not on Attic");
  assert.equal(keeps(a.home, "sk-fixture"), false, "Attic's key never comes along");

  // Attic away: what's done to its account says that it wasn't. From then on the page says it
  // doesn't answer (a minute after it couldn't be reached), and shows its account as it was.
  await attic.process.stop();
  const lost = await studio("POST", `kuvo/settings/every-account/${encodeURIComponent(key.id)}/signOut`, { was: (await rowOf(studio, "every-account", key.id)).revision }, app, 90000);
  assert.notEqual(lost.status, 200, lost.text);
  assert.match(lost.text, /Attic/);
  const away = await shows(studio, "every-account", "away-" + attic.key, "Nothing says that Attic doesn't answer.", Boolean, 120000);
  assert.match(away.title, /^Attic isn’t answering\. This is how it was .+\.$/);
  assert.equal((await rowOf(studio, "every-account", key.id)).value.where, "Only on Attic");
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
    each.env.KUVO_TEST_NPM_REGISTRY = npm.url;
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
