// Kuvo Code 0.7.2's data doesn't move, for every reason and at every point it can stop: the app offers to
// start fresh, and that ends in a Kuvo that works and is empty, with 0.7.2's folder and all else in the
// account as they were. `mac-installer.mjs` says what's real here.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { after, test } from "node:test";
import { readJSON, request, until, write } from "./adapter.mjs";
import { alive, botSession, earlierMac, everything, mac, onMac, used } from "./mac-installer.mjs";

// Where a move ends when it's killed there, in its own order.
const STEPS = ["Staging(Clone)", "Staging(Import)", "Staging(Database)", "Staging(Rewrite)", "Staging(Check)", "Prepared", "KeyCopies", "Keys",
  "FirstPlacement", "Placed", "FirstGitRepair", "FirstHistory", "CredentialCopy", "CredentialRetired", "Git", "Layout", "Published", "Settled"];
// What the new Kuvo, launchd and the stand-ins keep in the account: all else is compared.
const own = /^(\.kuvo-code|launchd|helpers|helper-asked|helper-secrets\..*|keys-asked|tools|tmp|\.npm|\.cache|\.local|\.zshrc|\.zprofile|\.bashrc|\.bash_profile|\.profile)$/;
const slug = folder => folder.replace(/[^a-zA-Z0-9]/g, "-");
const claudeItem = folder => `Claude Code-credentials-${createHash("sha256").update(folder.normalize("NFC")).digest("hex").slice(0, 8)}`;

let world;
const later = [];
after(async () => { for (const end of later.reverse()) await end(); });

/** One account for all of this, put back as 0.7.2 left it before each test. */
async function earlier() {
  if (!world) {
    const here = await mac({ after: end => later.push(end) }, { earlier: earlierMac }), { before, account, root } = here;
    used(before, { machines: [{ destination: "you@studio.invalid", identity: "studio", otherAddresses: ["studio.invalid"] }] });
    // Outside 0.7.2's folder, a move renames this history and hands this sign-in over.
    write(path.join(account, ".claude/projects", slug(path.join(before.S, "Chats/c1")), "thread.jsonl"), "one thread");
    write(path.join(before.S, "agents/claude/accounts/custom/profile.json"), "settings");
    const keychain = path.join(root, "claude.keychain-db"), security = (...args) => spawnSync("/usr/bin/security", args, { env: here.env, encoding: "utf8" });
    assert.equal(security("create-keychain", "-p", "fixture", keychain).status, 0);
    later.push(() => security("delete-keychain", keychain));
    here.env.KUVO_TEST_REHOME_KEYCHAIN = keychain;
    const first = path.join(root, "first");
    assert.equal(spawnSync("/bin/cp", ["-cRp", account, first]).status, 0);
    const item = claudeItem(path.join(before.S, "agents/claude/accounts/custom"));
    const moved = claudeItem(path.join(here.home, "agents/claude/accounts/custom"));
    world = { ...here, first, clean: { ...here.env }, security, keychain, item, moved,
      signIn: name => { const said = security("find-generic-password", "-s", name, "-w", keychain); return said.status === 0 ? said.stdout.trim() : null; } };
  }
  const { account, first, clean, env, ours, security, keychain, item, moved } = world;
  for (const name of Object.keys(env)) delete env[name];
  Object.assign(env, clean);
  spawnSync(path.join(account, "tools/launchctl"), ["bootout", "all"], { env });
  for (const pid of ours()) try { process.kill(pid, "SIGKILL"); } catch {}
  await until(() => !ours().length, () => `still running: ${ours()}`, 20000, 100);
  spawnSync("/bin/chmod", ["-R", "u+rwX", account]);
  fs.rmSync(account, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  assert.equal(spawnSync("/bin/cp", ["-cRp", first, account]).status, 0);
  security("delete-generic-password", "-s", moved, keychain);
  assert.equal(security("add-generic-password", "-U", "-a", "you", "-s", item, "-w", "a sign-in", keychain).status, 0);
  return { ...world, all: () => {
    const all = everything(account, name => own.test(name));
    for (const name of Object.keys(all)) if (name.startsWith("Library/LaunchAgents")) delete all[name];
    return all;
  } };
}

/** The installer asked to do something, however it ends. */
function run(here, verb, more = {}) {
  const said = spawnSync("/bin/sh", [path.join(here.root, "release/kuvo-install"), verb, "--app", here.bundle],
    { cwd: here.account, env: { ...here.env, ...more }, encoding: "utf8", timeout: 240000 });
  const lines = said.stdout.trim().split("\n").filter(Boolean).map(line => JSON.parse(line));
  return { code: said.status, killed: said.signal ?? (said.status === 137 ? "SIGKILL" : null), log: said.stderr, lines, ...lines.at(-1) };
}
/** 0.7.2's own keys stay in the Keychain until the new Kuvo has come up, as on a real Mac: a move in a test's
 * account deletes them, and the record of what it changed, as it ends. */
const keysStay = here => {
  const keys = path.join(here.bundle, "Contents/MacOS/kuvo-keys");
  fs.writeFileSync(keys, fs.readFileSync(keys, "utf8").replace("\ndelete-originals)\n", "\ndelete-originals)\n    exit 1\n"));
};
const killMove = (here, step) => {
  const said = run(here, "move", { KUVO_TEST_MOVE_ENDS_AT: step });
  assert.equal(said.killed, "SIGKILL", `the move should reach ${step}: ${JSON.stringify(said)}`);
};

const question = here => ({
  title: "Start fresh on this Mac?",
  says: [
    "Kuvo opens empty, without your sessions, bots, group chats, projects and settings.",
    `Nothing is deleted: it all stays on this Mac, in ~/Library/Application Support/${path.basename(here.before.S)}.`,
    "Kuvo won’t bring them over later by itself. The computers you added join again on their own.",
  ],
  confirm: "Start Fresh",
});

/** Kuvo is up, empty, and everything else is as it was. */
async function isFresh(here, before, { machines = true } = {}) {
  const listener = await here.answers();
  const ask = async route => {
    const answer = await request(listener, "GET", route, undefined, { "x-kuvo-from": "app" }, 60000);
    assert.equal(answer.status, 200, `${route}: ${answer.text}`);
    return answer.json;
  };
  assert.deepEqual((await ask("kuvo/bots")).bots, []);
  assert.deepEqual((await ask("kuvo/projects")).projects, []);
  assert.equal((await ask("kuvo/sessions/list")).sessions[botSession], undefined);
  const added = path.join(here.home, "machines.json");
  assert.deepEqual(fs.existsSync(added) ? readJSON(added).map(machine => machine.destination) : [], machines ? ["you@studio.invalid"] : []);
  assert.deepEqual(here.all(), before);
  assert.deepEqual([here.signIn(here.item), here.signIn(here.moved)], ["a sign-in", null], "Claude Code's sign-in is under its own name");
  assert.equal(fs.existsSync(path.join(here.home, "updates/start-fresh")), false);
  const status = here.ask("status");
  assert.deepEqual([status.verdict, status.verb ?? null, status.startFresh ?? null], ["ours", null, null]);
}

const bots = async here => {
  const said = await request(await here.answers(), "GET", "kuvo/bots", undefined, { "x-kuvo-from": "app" }, 60000);
  return said.json.bots.map(bot => bot.name);
};
/** launchd doesn't start anything, until what this gives back is called. */
const nothingStarts = here => {
  const launchctl = path.join(here.account, "tools/launchctl"), works = fs.readFileSync(launchctl);
  fs.writeFileSync(launchctl, "#!/bin/sh\n[ \"$1\" != print ] || exit 113\nexit 0\n");
  return () => fs.writeFileSync(launchctl, works);
};
const launchctl = (here, verb) => spawnSync(path.join(here.account, "tools/launchctl"), [verb, "all"], { env: here.env, stdio: "ignore" });
/** Kuvo started again, as with the Mac. */
async function again(here) {
  const { pid } = await here.answers();
  launchctl(here, "bootout");
  await until(() => !here.ours().length, () => `still running: ${here.ours()}`, 20000, 100);
  launchctl(here, "bootstrap");
  await here.answers(pid);
}

async function startsFresh(here, before, more) {
  const done = run(here, "fresh");
  assert.deepEqual([done.code, done.result, done.started], [0, "done", true], JSON.stringify(done));
  await isFresh(here, before, more);
  return done;
}

const database = here => path.join(here.before.S, "opencode/data/opencode/opencode.db");
const why = {
  "its sessions' database is damaged": { harm: here => {
    for (const end of ["-wal", "-shm"]) fs.rmSync(database(here) + end, { force: true });
    fs.writeFileSync(database(here), "not a database, whatever its name says ".repeat(200));
  } },
  "a file of its can't be read": { harm: here => fs.chmodSync(path.join(here.before.S, "Chats/c1/notes.md"), 0) },
  "a folder of its can't be read": { harm: here => fs.chmodSync(path.join(here.before.S, "opencode"), 0) },
  "its preferences are damaged": { harm: here => fs.writeFileSync(here.before.preferences, "bplist00 and nothing"), machines: false },
  "the Keychain is locked": { harm: here => write(path.join(here.account, "keychain-locked"), "") },
  "macOS doesn't give out its keys": { harm: here => write(path.join(here.account, "keychain-not-allowed"), "") },
  "the copied keys can't be read": { harm: here => write(path.join(here.account, "helper-cannot-read"), "") },
  "taking the move back fails too": { harm: here => {
    write(path.join(here.account, "helper-cannot-read"), "");
    const keys = path.join(here.account, "tools/helper-keys");
    fs.writeFileSync(keys, fs.readFileSync(keys, "utf8").replace("uncopy) ", "uncopy) exit 1; "));
  } },
  "copying it gets nowhere": { harm: here => {
    const copier = path.join(here.account, "tools/copier");
    write(copier, "#!/bin/sh\nexec /bin/sleep 600\n", { mode: 0o700 });
    Object.assign(here.env, { KUVO_TEST_MOVE_COPIER: copier, KUVO_TEST_MOVE_STALLS_MS: "800" });
  }, says: /^Copying your sessions got nowhere for 10 minutes, so Kuvo stopped and left everything as it was\./ },
};

for (const [reason, { harm, says, machines }] of Object.entries(why)) {
  test(`a new Kuvo where 0.7.2's data doesn't move: ${reason}`, onMac, async () => {
    const here = await earlier();
    harm(here);
    const before = here.all();
    const failed = run(here, "move");
    assert.notEqual(failed.code, 0, JSON.stringify(failed));
    const offer = question(here);
    if (machines === false) offer.says[2] = "Kuvo won’t bring them over later by itself.";
    // (What it had can be told apart no better where that's what can't be read.)
    if (reason.includes("folder")) offer.says[0] = failed.startFresh?.says[0];
    assert.deepEqual(failed.startFresh, offer, JSON.stringify(failed));
    if (says) assert.match(failed.message, says);
    assert.deepEqual(here.ask("status").startFresh, failed.startFresh, "the app opened again asks the same");
    for (const name of ["KUVO_TEST_MOVE_COPIER", "KUVO_TEST_MOVE_STALLS_MS"]) delete here.env[name];
    await startsFresh(here, before, { machines: machines ?? true });
  });
}

test("a new Kuvo beside a 0.7.2 that has its sessions open and doesn't quit", onMac, async t => {
  const here = await earlier(), before = here.all();
  const file = path.join(here.before.S, "opencode/data/opencode/held.db");
  const holder = spawn("/bin/sh", ["-c", `exec 3>>"$1"; echo open; exec /bin/sleep 600`, "holder", file], { stdio: ["ignore", "pipe", "ignore"] });
  t.after(() => holder.kill("SIGKILL"));
  await new Promise(done => holder.stdout.once("data", done));
  before[path.relative(here.account, file)] = here.all()[path.relative(here.account, file)];
  const failed = run(here, "move");
  assert.notEqual(failed.code, 0, JSON.stringify(failed));
  assert.deepEqual(failed.startFresh, question(here));
  await startsFresh(here, before);
  assert.ok(alive(holder.pid), "another program isn't ended");
});

for (const step of STEPS) {
  test(`a new Kuvo where the move was cut short: ${step}`, onMac, async () => {
    const here = await earlier();
    keysStay(here);
    const before = here.all();
    killMove(here, step);
    // (Trying again can't get past it either.)
    const record = path.join(here.home, "updates/rehome/publication.json");
    if (fs.existsSync(record) && STEPS.indexOf(step) % 2) {
      const text = fs.readFileSync(record, "utf8");
      fs.writeFileSync(record, text.replace(/"release":"[^"]*"/, '"release":"/gone"'));
    }
    assert.deepEqual(here.ask("status").startFresh, question(here));
    await startsFresh(here, before);
  });
}

test("a new Kuvo where the move's own record can't be read", onMac, async () => {
  const here = await earlier(), before = here.all();
  killMove(here, "Keys");
  fs.writeFileSync(path.join(here.home, "updates/rehome/publication.json"), "{");
  fs.writeFileSync(path.join(here.home, "updates/rehome/journal.json"), "{");
  const status = run(here, "status");
  assert.deepEqual(status.startFresh, question(here), JSON.stringify(status));
  await startsFresh(here, before);
});

test("a new Kuvo where what the cut-short move had unpacked is damaged, and its lock names another program", onMac, async () => {
  const here = await earlier(), before = here.all();
  killMove(here, "Prepared");
  const install = path.join(here.home, "updates/install");
  for (const release of fs.readdirSync(install)) fs.rmSync(path.join(install, release, "release/bin/Kuvo Helper.app"), { recursive: true });
  const lock = path.join(here.home, ".folder-upgrade.lock");
  const [owner] = fs.readdirSync(lock);
  fs.renameSync(path.join(lock, owner), path.join(lock, owner.replace(/^owner-\d+-/, `owner-${process.pid}-`)));
  assert.notEqual(run(here, "move").code, 0);
  await startsFresh(here, before);
});

/** A folder of the account's, on a disk of its own, so nothing else on this Mac fills up: what fills it and
 * takes that away again. */
async function diskAt(t, here, folder) {
  const image = path.join(here.root, "full.sparseimage"), hdiutil = (...args) => spawnSync("/usr/bin/hdiutil", args, { encoding: "utf8" });
  fs.rmSync(image, { force: true });
  const made = hdiutil("create", "-size", "4g", "-type", "SPARSE", "-fs", "APFS", "-volname", "kuvo-full", image);
  assert.equal(made.status, 0, made.stderr);
  fs.mkdirSync(folder, { recursive: true });
  const attached = hdiutil("attach", "-nobrowse", "-owners", "off", "-mountpoint", folder, image);
  assert.equal(attached.status, 0, attached.stderr);
  const detach = () => {
    spawnSync("/bin/sh", ["-c", `[ ! -x "$1" ] || "$1" bootout all`, "stop", path.join(here.account, "tools/launchctl")], { env: here.env });
    for (const pid of here.ours()) try { process.kill(pid, "SIGKILL"); } catch {}
    return until(() => hdiutil("detach", "-force", folder).status === 0 || !hdiutil("info").stdout.includes(image), "the disk should come off", 20000, 500);
  };
  t.after(detach);
  const ballast = path.join(folder, "ballast");
  return { detach, empty: () => fs.rmSync(ballast), fill() {
    const file = fs.openSync(ballast, "w");
    for (let size = 64 << 20; size >= 4096; size >>= 1) {
      const block = Buffer.alloc(size, 7);
      try { for (;;) if (fs.writeSync(file, block) < size) break; } catch (error) { assert.equal(error.code, "ENOSPC"); }
    }
    fs.closeSync(file);
  } };
}
const full = /^This computer’s disk is full, so Kuvo couldn’t be set up\. Free up \d[\d.,]* [MG]B on \S.*, then try again\.$/;

test("a new Kuvo where the disk is full: nothing is begun, and it can be asked again once there's room", onMac, async t => {
  const here = await earlier(), disk = await diskAt(t, here, here.home);
  const before = here.all(), staged = path.join(here.home, "updates/rehome/rust-stage/copied");
  write(staged, Buffer.alloc(4 << 20, 1));
  disk.fill();
  const failed = run(here, "move");
  assert.notEqual(failed.code, 0, JSON.stringify(failed));
  assert.deepEqual(failed.startFresh, question(here), JSON.stringify(failed));
  const said = run(here, "fresh");
  assert.equal(said.code, 1, JSON.stringify(said));
  assert.match(said.message, full);
  assert.deepEqual(said.startFresh, question(here));
  assert.deepEqual([here.ask("status").verb, fs.existsSync(staged)], ["move", false], "the move's own copies made what room they could");
  disk.empty();
  await startsFresh(here, before);
  await disk.detach();
});

for (const step of ["FirstPlacement", "Git"]) {
  test(`a fresh start that finds the disk full leaves the move able to go on: ${step}`, onMac, async t => {
    const here = await earlier(), disk = await diskAt(t, here, here.account);
    assert.equal(spawnSync("/bin/cp", ["-Rp", here.first + "/.", here.account]).status, 0);
    killMove(here, step);
    disk.fill();
    const said = run(here, "fresh");
    assert.equal(said.code, 1, JSON.stringify(said));
    assert.deepEqual(said.startFresh, question(here));
    disk.empty();
    const moved = run(here, "move");
    assert.deepEqual([moved.code, moved.result, moved.started], [0, "done", true], JSON.stringify(moved));
    assert.deepEqual(await bots(here), ["Scout"]);
    assert.match(said.message, full);
    await disk.detach();
  });
}

test("starting fresh, killed after every step, goes on with that at the next start", { ...onMac, timeout: 1200000 }, async () => {
  for (let step = 1; ; step++) {
    const here = await earlier(), before = here.all();
    killMove(here, "Git");
    const cut = run(here, "fresh", { KUVO_TEST_FRESH_ENDS_AT: String(step) });
    if (!cut.killed) {
      assert.equal(cut.result, "done", JSON.stringify(cut));
      assert.ok(step > 8, `only ${step - 1} steps were cut`);
      break;
    }
    if (fs.existsSync(path.join(here.home, "updates/start-fresh"))) {
      const status = here.ask("status");
      assert.deepEqual([status.verdict, status.verb, status.startFresh ?? null], ["fresh", "new", null], `step ${step}: ${JSON.stringify(status)}`);
    }
    // (The app opening: whatever the installer names is run.)
    const { verb } = here.ask("status"), on = here.ask(verb);
    assert.deepEqual([on.code, on.started], [0, true], `step ${step}: ${JSON.stringify(on)}`);
    await isFresh(here, before);
  }
});

test("a moved Kuvo that never came up can be left for a new one, and one that did can't", onMac, async () => {
  const here = await earlier();
  keysStay(here);
  const before = here.all();
  const starts = nothingStarts(here), moved = run(here, "move");
  assert.equal(moved.result, "done", JSON.stringify(moved));
  const status = here.ask("status");
  assert.equal(status.verdict, "ours");
  assert.deepEqual(status.startFresh, question(here));
  starts();
  await startsFresh(here, before);

  const other = await earlier();
  keysStay(other);
  other.open();
  await other.answers();
  await until(() => !other.ask("status").startFresh, "a Kuvo that came up isn't offered to be left", 20000);
  const refused = run(other, "fresh");
  assert.deepEqual([refused.code, refused.result, refused.startFresh ?? null], [1, "refused", null], JSON.stringify(refused));
  // However damaged the move's records are by then: that Kuvo is in use.
  for (const record of ["journal.json", "publication.json"]) fs.writeFileSync(path.join(other.home, "updates/rehome", record), "{");
  assert.equal(run(other, "status").startFresh, undefined);
  const still = run(other, "fresh");
  assert.deepEqual([still.code, still.result, still.startFresh ?? null], [1, "refused", null], JSON.stringify(still));
  assert.ok((await (await request(await other.answers(), "GET", "kuvo/bots", undefined, { "x-kuvo-from": "app" })).json).bots.length, "its data is there");
});

test("a moved Kuvo that saved its setup and never came up leaves none of it to the new one", onMac, async () => {
  const here = await earlier();
  keysStay(here);
  const before = here.all();
  // Its first start ends right after its setup is saved, on a trial it never confirms.
  const starts = nothingStarts(here);
  assert.equal(run(here, "move").result, "done");
  const made = { "run/setup.db": "a setup of its own", "run/setup.db-wal": "its last change", "run/setup.head": "x".repeat(32),
    "run/link.json": JSON.stringify({ formatVersion: 2, key: "another" }), "run/previous": "bin/earlier", "run/keeper-rollback": "bin/later" };
  for (const [name, text] of Object.entries(made)) write(path.join(here.home, name), text);
  assert.deepEqual(here.ask("status").startFresh, question(here));
  starts();
  await startsFresh(here, before);
  const reads = (folder, name) => { try { return fs.readFileSync(path.join(folder, name), "utf8"); } catch { return null; } };
  for (const [name, text] of Object.entries(made)) assert.notEqual(reads(here.home, name), text, `${name} isn't the new one's`);
  for (const name of ["run/previous", "run/keeper-rollback"]) assert.equal(reads(here.home, name), null, `no update waits to be confirmed: ${name}`);
  const kept = fs.readdirSync(path.join(here.home, "trash")).map(name => path.join(here.home, "trash", name));
  for (const [name, text] of Object.entries(made)) assert.ok(kept.some(folder => reads(folder, name) === text), `${name} is kept`);
});

test("what couldn't be put back is tried again at each start, until it's back", onMac, async () => {
  const here = await earlier(), before = here.all(), keychain = here.env.KUVO_TEST_REHOME_KEYCHAIN;
  killMove(here, "CredentialRetired");
  const left = path.join(here.home, "updates/put-back.json"), history = path.join(here.account, ".claude/projects");
  // (macOS finds nothing in a Keychain it can't open, and says no more than that.)
  here.env.KUVO_TEST_REHOME_KEYCHAIN = path.join(here.root, "damaged.keychain-db");
  fs.writeFileSync(here.env.KUVO_TEST_REHOME_KEYCHAIN, "not a Keychain");
  fs.chmodSync(history, 0o500);
  const done = run(here, "fresh");
  assert.deepEqual([done.code, done.result, done.started], [0, "done", true], JSON.stringify(done));
  await again(here);
  assert.ok(fs.existsSync(left), "it's still to be put back");
  assert.equal(here.signIn(here.item), null);

  // One of them can be, and the other isn't given up.
  fs.chmodSync(history, 0o755);
  await again(here);
  await until(() => JSON.stringify(here.all()) === JSON.stringify(before), "the history has its name again", 20000);
  assert.ok(fs.existsSync(left), "the sign-in is still to be put back");
  here.env.KUVO_TEST_REHOME_KEYCHAIN = keychain;
  await again(here);
  await until(() => !fs.existsSync(left), "all of it is back", 20000);
  await isFresh(here, before);
});

test("a fresh start that can't note what stays to be put back sets nothing aside, and goes on at the next start", onMac, async () => {
  const here = await earlier(), before = here.all();
  killMove(here, "Git");
  const history = path.join(here.account, ".claude/projects"), left = path.join(here.home, "updates/put-back.json");
  fs.chmodSync(history, 0o500);
  fs.mkdirSync(left);
  const placed = () => ["", "trash"].map(folder => fs.readdirSync(path.join(here.home, folder)).filter(name => !name.startsWith(".")));
  const there = placed();
  const failed = run(here, "fresh");
  assert.deepEqual([failed.code, failed.result], [1, "failed"], JSON.stringify(failed));
  assert.ok(fs.existsSync(path.join(here.home, "updates/rehome/publication.json")), "the move's record is still there");
  assert.deepEqual(placed(), there);
  fs.rmdirSync(left);
  const on = here.ask(here.ask("status").verb);
  assert.deepEqual([on.code, on.started], [0, true], JSON.stringify(on));
  await here.answers();
  assert.ok(fs.existsSync(left), "it's still to be put back");
  fs.chmodSync(history, 0o755);
  await again(here);
  await until(() => !fs.existsSync(left), "all of it is back", 20000);
  await isFresh(here, before);
});

test("history the new Kuvo has used since keeps its name, and no old search index goes beside its own", onMac, async () => {
  const here = await earlier(), chat = path.join(here.before.S, "Chats/c1");
  const projects = path.join(here.account, ".claude/projects"), sessions = path.join(here.account, ".grok/sessions");
  const deep = path.join(slug(chat), "thread/subagents");
  write(path.join(projects, deep, "one.jsonl"), "a helper's thread");
  write(path.join(sessions, encodeURIComponent(chat), "s1.json"), "a Grok thread");
  for (const end of ["", "-wal"]) write(path.join(sessions, "session_search.sqlite" + end), "0.7.2's index");
  killMove(here, "Git");
  const left = path.join(here.home, "updates/put-back.json");
  const [name] = fs.readdirSync(projects), used = path.join(projects, name, "thread/subagents");
  assert.notEqual(name, slug(chat));
  for (const folder of [projects, sessions]) fs.chmodSync(folder, 0o500);
  assert.equal(run(here, "fresh").result, "done");
  await here.answers();
  assert.ok(fs.existsSync(left), "it's still to be put back");
  fs.appendFileSync(path.join(used, "one.jsonl"), ", gone on with in the new Kuvo");
  for (const folder of [projects, sessions]) fs.chmodSync(folder, 0o755);
  write(path.join(sessions, "session_search.sqlite"), "the new Kuvo's index");
  // Where it can't be told whether it was used, it's left for later.
  fs.chmodSync(used, 0);
  await again(here);
  await until(() => fs.existsSync(path.join(sessions, encodeURIComponent(chat))), "the unused one has its name again", 20000);
  assert.deepEqual(fs.readdirSync(sessions).sort(), [encodeURIComponent(chat), "session_search.sqlite"].sort());
  assert.equal(fs.readFileSync(path.join(sessions, "session_search.sqlite"), "utf8"), "the new Kuvo's index");
  assert.deepEqual([fs.readdirSync(projects), fs.existsSync(left)], [[name], true]);
  fs.chmodSync(used, 0o755);
  await again(here);
  await until(() => !fs.existsSync(left), "it isn't tried again", 20000);
  assert.deepEqual([fs.readdirSync(projects), fs.readdirSync(used).sort()], [[name], ["one.jsonl"]]);
});

test("a moved Kuvo that came up just as start fresh was pressed is theirs", onMac, async () => {
  const here = await earlier();
  keysStay(here);
  const starts = nothingStarts(here);
  assert.equal(run(here, "move").result, "done");
  assert.equal(run(here, "fresh", { KUVO_TEST_FRESH_ENDS_AT: "1" }).killed, "SIGKILL");
  // (Its start had got as far as this when it was marked, and the installer couldn't stop it.)
  fs.rmSync(path.join(here.home, "updates/rehome/never-up"));
  starts();
  const { verb } = here.ask("status"), on = here.ask(verb);
  assert.deepEqual([on.code, on.result, on.started], [0, "nothing", true], JSON.stringify(on));
  assert.deepEqual(await bots(here), ["Scout"]);
  assert.equal(here.ask("status").startFresh, undefined);
  assert.equal(run(here, "fresh").result, "refused");
});

test("a moved Kuvo that answered is in use, also where that can't be noted", onMac, async () => {
  const here = await earlier();
  keysStay(here);
  const starts = nothingStarts(here);
  assert.equal(run(here, "move").result, "done");
  fs.chmodSync(path.join(here.home, "updates/rehome"), 0o500);
  starts();
  launchctl(here, "bootstrap");
  await here.answers();
  await until(() => fs.existsSync(path.join(here.home, "run/serve.answers")), "it takes requests", 20000);
  assert.ok(fs.existsSync(path.join(here.home, "updates/rehome/never-up")));
  launchctl(here, "bootout");
  assert.equal(here.ask("status").startFresh, undefined);
  assert.equal(run(here, "fresh").result, "refused");
});

test("start fresh pressed twice, and once it's done", onMac, async () => {
  const here = await earlier(), before = here.all();
  killMove(here, "Placed");
  const ask = () => new Promise(done => {
    const child = spawn("/bin/sh", [path.join(here.root, "release/kuvo-install"), "fresh", "--app", here.bundle], { cwd: here.account, env: here.env });
    let said = "";
    child.stdout.on("data", data => said += data);
    child.once("close", code => done({ code, ...JSON.parse(said.trim().split("\n").at(-1)) }));
  });
  const both = await Promise.all([ask(), ask()]);
  assert.ok(both.some(answer => answer.result === "done"), JSON.stringify(both));
  await isFresh(here, before);
  const pid = (await here.answers()).pid;
  assert.equal(run(here, "fresh").result, "refused");
  assert.equal((await here.answers()).pid, pid);
});

test("nothing offers a fresh start before anything failed for good, or with nothing of 0.7.2's there", onMac, async () => {
  const here = await earlier(), before = everything(here.account);
  const untried = here.ask("status"), refused = run(here, "fresh");
  assert.deepEqual([untried.verb, untried.startFresh ?? null], ["move", null], "no move was tried yet");
  assert.deepEqual([refused.code, refused.result, refused.startFresh ?? null], [1, "refused", null], JSON.stringify(refused));
  assert.deepEqual(here.all(), Object.fromEntries(Object.entries(before).filter(([name]) => !own.test(name.split("/")[0]))));
  const copier = path.join(here.account, "tools/copier");
  write(copier, "#!/bin/sh\nexec /bin/sleep 300\n", { mode: 0o700 });
  const move = spawn("/bin/sh", [path.join(here.root, "release/kuvo-install"), "move", "--app", here.bundle],
    { cwd: here.account, env: { ...here.env, KUVO_TEST_MOVE_COPIER: copier } });
  await until(() => here.ask("status").verdict === "waits", "the move should be under way", 30000, 200);
  const status = here.ask("status"), asked = run(here, "fresh");
  assert.equal(status.startFresh, undefined);
  assert.deepEqual([asked.code, asked.result], [4, "waits"], JSON.stringify(asked));
  const ended = new Promise(done => move.once("close", done));
  for (const pid of here.movers()) process.kill(pid, "SIGKILL");
  await ended;

  // An installer at work, before it has the move's own lock.
  assert.deepEqual(here.ask("status").startFresh, question(here), "this one was stopped");
  const lock = path.join(here.home, "updates/.install-media.lock");
  const holder = spawn("/usr/bin/lockf", ["-k", lock, "/bin/sh", "-c", "echo held; exec /bin/sleep 300"], { stdio: ["ignore", "pipe", "ignore"], detached: true });
  await new Promise(done => holder.stdout.once("data", done));
  assert.equal(here.ask("status").startFresh, undefined);
  process.kill(-holder.pid, "SIGKILL");

  const none = await earlier();
  fs.rmSync(none.before.S, { recursive: true });
  assert.equal(none.ask("status").startFresh, undefined);
  assert.equal(run(none, "fresh").result, "refused");
});

test("the move waits while macOS asks for the Mac's password, and says so", onMac, async () => {
  const here = await earlier(), asks = path.join(here.account, "tools/asks");
  const keys = path.join(here.bundle, "Contents/MacOS/kuvo-keys");
  fs.writeFileSync(keys, fs.readFileSync(keys, "utf8").replace("\ncopy)\n", `\ncopy)\n: >'${asks}'; sleep 4; rm '${asks}'; sleep 2\n`));
  const done = run(here, "move", { KUVO_TEST_KEYCHAIN_ASKS: asks });
  assert.equal(done.result, "done", JSON.stringify(done));
  const said = done.lines.filter(line => line.step === "keys").map(line => line.waits ?? null);
  assert.deepEqual(said, ["Kuvo is waiting for you: macOS asks whether it may use this Mac’s keys. Enter your Mac’s password and click Always Allow.", null]);
});

test("0.7.2's data still moves after a fresh start, once that Kuvo's folder is out of the way", onMac, async () => {
  const here = await earlier(), before = here.all();
  write(path.join(here.account, "keychain-locked"), "");
  run(here, "move");
  assert.equal(run(here, "fresh").result, "done");
  await here.answers();
  spawnSync(path.join(here.account, "tools/launchctl"), ["bootout", "all"], { env: here.env });
  await until(() => !here.ours().length, () => `still running: ${here.ours()}`, 20000, 100);
  fs.renameSync(here.home, path.join(here.account, ".kuvo-code-fresh"));
  fs.rmSync(path.join(here.account, "keychain-locked"));
  assert.deepEqual(here.open(), { verdict: "app-07", ran: "move" });
  const listener = await here.answers();
  const { bots } = (await request(listener, "GET", "kuvo/bots", undefined, { "x-kuvo-from": "app" })).json;
  assert.deepEqual(bots.map(bot => bot.name), ["Scout"]);
  const folder = path.relative(here.account, here.before.S);
  const kept = all => Object.fromEntries(Object.entries(all).filter(([name]) => name.startsWith(folder)));
  assert.deepEqual(kept(here.all()), kept(before));
});
