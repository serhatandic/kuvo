// Remove Kuvo (`kuvo/removal`) on a computer its shell keeper runs, as Linux and WSL are: asked over
// the route as an app asks it, carried out by the real worker. The keeper, the resident, its worker
// and a coding agent's holder are real, in an account of the test's own; Claude and the account's
// crontab are stand-ins. (On a Mac it's a machine's home, which the same keeper runs.)
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { bench } from "./bench.mjs";
import { boxBinary, boxCommand, isolatedEnv, launch, localRelay, readJSON, request, scratch, until, write } from "./adapter.mjs";
import { canUse, claudeEnvironment, headers, heldClaude, result, seedSession, stopFixtureHolders, stopPids } from "./claude.mjs";
import { digest, encode, releaseProgram } from "./install-media.mjs";
import { mac, onMac } from "./mac-installer.mjs";

const unix = { timeout: 300000, skip: process.platform === "win32" && "Windows has no shell keeper" };
const resource = name => fs.readFileSync(new URL(`../../box/resources/${name}`, import.meta.url), "utf8");
const alive = pid => { try { process.kill(pid, 0); return true; } catch { return false; } };
const others = "PATH=/usr/bin:/bin\n0 1 * * * echo another-job\n";
const kuvos = '@reboot sh "$HOME/.kuvo-code/bin/.kuvo-start-keeper" >/dev/null 2>&1 # kuvo-code: starts its engine again after a restart\n'
  + '*/5 * * * * "$HOME/.kuvo-code/rescue/kuvo-box" keep rescue >/dev/null 2>&1 # kuvo-code: rescue keeper\n';

/** `joins`: the setup it's in from its first start (`{ relay, code }`). */
async function computer(t, joins) {
  const binary = boxBinary();
  const root = fs.realpathSync(scratch());
  const relay = joins?.relay ?? await localRelay();
  const base = isolatedEnv(root), account = base.HOME, home = path.join(account, ".kuvo-code"), run = path.join(home, "run");
  const version = "0.8.0", selected = `versions/${version}-111111111111`;
  const keeper = resource("keeper/kuvo-start").replaceAll("@ENGINE@", "2.2.6");
  const files = { "bin/kuvo-box": fs.readFileSync(releaseProgram(binary)), "bin/box-version": version + "\n", "bin/kuvo-start": keeper,
    "bin/.kuvo-start-keeper": keeper, "bin/kuvo-setsid": resource("keeper/kuvo-setsid"), "bin/bot-words.json": resource("shared/bot-words.json") };
  for (const [name, bytes] of Object.entries(files)) write(path.join(home, selected, name), bytes, { mode: 0o700 });
  write(path.join(home, selected, "box.json"), encode({ kuvo: "box/1", version, launch: "rust", engine: "2.2.6",
    files: Object.fromEntries(Object.entries(files).map(([name, bytes]) => [name, digest(bytes)])) }));
  fs.symlinkSync(selected + "/bin", path.join(home, "bin"), "dir");
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "workspace/notes.md"), "kept work");
  // What works without Kuvo: an agent's program on the account's path, and the agents' own sign-ins.
  const own = { ".local/bin/codex": "#!/bin/sh\necho codex\n", ".codex/auth.json": '{"tokens":"own"}', "projects/app/main.rs": "fn main() {}\n" };
  for (const [name, text] of Object.entries(own)) write(path.join(account, name), text, { mode: 0o700 });
  const tools = path.join(account, "tools"), table = path.join(tools, "table"), deny = path.join(tools, "deny");
  write(table, others + kuvos);
  write(path.join(tools, "crontab"), '#!/bin/sh\nd=$KUVO_TEST_UNINSTALL_TOOLS\ncase "$1" in\n  -l) [ ! -f "$d/deny" ] || { echo "crontab: not allowed" >&2; exit 1; }; cat "$d/table";;\n  -) cat >"$d/table";;\nesac\n', { mode: 0o700 });
  for (const name of ["launchctl", "caffeinate"]) write(path.join(tools, name), "#!/bin/sh\nexit 113\n", { mode: 0o700 });
  const claude = claudeEnvironment(binary, home, base, { turns: true });
  // (The stand-in Claude's sign-in is the account's own, as Claude Code keeps it.)
  own[".claude/.credentials.json"] = fs.readFileSync(path.join(account, ".claude/.credentials.json"), "utf8");
  const env = { ...claude, PATH: `${tools}:${claude.PATH}`, KUVO_SANDBOX: "off", KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_KEEP_ROUND: "1",
    KUVO_TEST_PRICE_FEEDS: "off", KUVO_TEST_RELAY: relay.url, KUVO_RELAY_URL: relay.url, KUVO_TEST_UNINSTALL_TOOLS: tools };
  const session = "ses_claude_removed";
  seedSession(home, session);
  const questions = [{ question: "Tea or coffee?", header: "Drink", options: [{ label: "Tea" }, { label: "Coffee" }], multiSelect: false }];
  write(path.join(account, "claude-script.json"), JSON.stringify({ "ask me": [canUse("q1", "AskUserQuestion", { questions }, "toolu_q1"), { reply: "q1", allow: [result(["$UUID"])] }] }));
  const seen = new Set();
  const listener = async (earlier, why) => {
    const ready = await until(async () => {
      try {
        const record = readJSON(path.join(run, "serve.json"));
        return record.pid !== earlier && (await request(record, "GET", "kuvo/info")).status === 200 && record;
      } catch { return false; }
    }, () => `${why}\n${notes()}`, 60000);
    seen.add(ready.pid);
    return ready;
  };
  const notes = () => [started.log(), ...["removal-failed.json", "removal-asked.json", "removing.json", "off", "box.pid", "serve.json", "serve.log"].map(name => {
    try { return `${name}: ${fs.readFileSync(path.join(run, name), "utf8").slice(-1500)}`; } catch { return `${name}: none`; }
  }), `holders: ${fs.existsSync(path.join(run, "agents/hold")) ? fs.readdirSync(path.join(run, "agents/hold"), { recursive: true }).join(", ") : "none"}`, `residents: ${[...seen].map(pid => `${pid} ${alive(pid) ? "runs" : "gone"}`).join(", ")}`].join("\n");
  if (joins) {
    const joining = boxCommand(binary, home, env, relay, ["install", "--join"]);
    joining.child.stdin.end(joins.code + "\n");
    assert.equal((await joining.exited).code, 0, joining.log());
  }
  const started = launch("sh", [path.join(home, "bin/.kuvo-start-keeper"), "keep"], env, home);
  t.after(async () => {
    // (A keeper started again after a refusal is the shell's own child no longer: stopped as it stops itself.)
    if (fs.existsSync(path.join(home, "bin/.kuvo-start-keeper"))) await launch("sh", [path.join(home, "bin/.kuvo-start-keeper"), "off"], env, account).exited;
    await started.stop();
    await stopPids([...seen]);
    await stopFixtureHolders(home);
    if (!joins) await relay.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  });
  return {
    home, run, table, deny, tools, account, started, notes, listener,
    path: name => path.join(home, name),
    sheet: async record => (await request(record, "GET", "kuvo/removal", undefined, headers)).json,
    /** Kuvo's uninstall in a terminal, with no one to ask. */
    uninstall: how => launch("sh", ["-c", `exec "${home}/bin/kuvo-box" uninstall-linux --${how} 1>&2`], env, account),
    async remove(record, choice) {
      const asked = await request(record, "POST", "kuvo/removal", { choice }, headers);
      assert.equal(asked.status, 202, asked.text);
      assert.equal(asked.json.state, "removing");
    },
    /** A turn of Claude's waiting on its question, its process under a holder of its own. */
    async held(record) {
      const asked = await request(record, "POST", `kuvo/agents/api/session/${session}/prompt`, { id: "msg_removed", text: "ask me" }, headers);
      assert.equal(asked.status, 200, asked.text);
      const holder = await until(() => heldClaude(home, session), () => `Claude's holder should be recorded\n${notes()}`);
      return [holder.pid, holder.child].filter(Boolean);
    },
    ownStays() {
      for (const [name, text] of Object.entries(own)) assert.equal(fs.readFileSync(path.join(account, name), "utf8"), text, `${name} works without Kuvo: it stays`);
    },
  };
}

for (const choice of ["keep", "all"]) {
  test(choice === "keep" ? "Remove Kuvo, Keep Data stops all of Kuvo and leaves its folder for a reinstall"
    : "Remove Kuvo & All Data stops all of Kuvo and erases its folder", unix, async t => {
    const here = await computer(t);
    const resident = await here.listener(undefined, "the keeper should start Kuvo");
    const agents = await here.held(resident);
    await here.remove(resident, choice);
    // (The folder's receipt and the job go last: nothing of the removal itself stays either.)
    const left = choice === "keep" ? () => ["removing.json", "removal-asked.json"].filter(name => fs.existsSync(path.join(here.run, name)))
      : () => fs.readdirSync(here.account).filter(name => name.startsWith(".kuvo"));
    const done = () => (choice === "all" || fs.existsSync(here.path("run/removed.json"))) && !left().length;
    await until(() => done() || fs.existsSync(here.path("run/removal-failed.json")), () => `the removal should end\n${here.notes()}`, 200000);
    assert.ok(done(), `the removal should finish\n${here.notes()}`);
    await until(() => ![resident.pid, ...agents].some(alive), () => `nothing of Kuvo's should still run\n${here.notes()}`, 20000);
    await here.started.exited;
    assert.equal(fs.readFileSync(here.table, "utf8"), others, "only Kuvo's startup lines go");
    here.ownStays();
    if (choice === "keep") {
      assert.equal(fs.readFileSync(here.path("workspace/notes.md"), "utf8"), "kept work");
      assert.ok(fs.existsSync(here.path("run/off")), "nothing starts it again");
    }
  });
}

for (const keeper of ["waits", "has died"]) test(`a removal that can't go on starts Kuvo again where its keeper ${keeper}, says why, and can be chosen again`, unix, async t => {
  const here = await computer(t);
  const resident = await here.listener(undefined, "the keeper should start Kuvo");
  if (keeper === "has died") await here.started.stop();
  write(here.deny, "");
  await here.remove(resident, "all");
  const again = await here.listener(resident.pid, "Kuvo should start again by itself");
  const keeping = Number(fs.readFileSync(here.path("run/box.pid"), "utf8"));
  assert.equal(keeping === here.started.child.pid, keeper === "waits", "the keeper that waited starts it, or another does");
  assert.ok(alive(keeping), "its keeper runs");
  const sheet = await here.sheet(again);
  assert.match(sheet.problem, /^Removing Kuvo here didn’t finish: Kuvo’s startup entries couldn’t be removed: .*crontab.* Choose again to go on with it\.$/, JSON.stringify(sheet));
  assert.equal(sheet.state, undefined, "it isn't said to be under way");
  assert.equal(fs.existsSync(here.path("run/off")), false);
  assert.equal(fs.existsSync(here.path("run/removal-asked.json")), false, "a removal given up on isn't still asked");
  // (On Linux the keeper writes its lines anew as it starts.)
  const table = fs.readFileSync(here.table, "utf8");
  assert.ok(table.startsWith(others) && table.includes("# kuvo-code: starts its engine again after a restart"), `its startup lines stay with it\n${table}`);
  assert.equal(fs.readFileSync(here.path("workspace/notes.md"), "utf8"), "kept work");
  fs.rmSync(here.deny);
  await here.remove(again, "all");
  await until(() => !fs.existsSync(here.home), () => `chosen again, it should finish\n${here.notes()}`, 60000);
  assert.equal(fs.readFileSync(here.table, "utf8"), others);
  here.ownStays();
});

test("the keeper waits while its folder is being erased", unix, async t => {
  const here = await computer(t);
  const resident = await here.listener(undefined, "the keeper should start Kuvo");
  write(here.path("run/off"), "");
  await stopPids([resident.pid]);
  // A worker that takes several of the keeper's rounds to erase the folder it set aside.
  const worker = launch(process.execPath, ["-e", "setTimeout(() => {}, 5000)", "kuvo-box remove-kuvo"], isolatedEnv(path.dirname(here.account)), here.account);
  t.after(() => worker.stop());
  const ended = [];
  const both = Promise.all([worker.exited.then(() => ended.push("worker")), here.started.exited.then(() => ended.push("keeper"))]);
  const receipts = path.join(here.account, ".kuvo-code-removal-receipts");
  fs.mkdirSync(receipts);
  fs.renameSync(here.home, path.join(receipts, `erase-removal-${worker.child.pid}`));
  await both;
  assert.deepEqual(ended, ["worker", "keeper"], "in WSL 2 the distribution runs only while its keeper does");
});

/** A main computer, and one in its setup with worktrees (`made` by Kuvo, or one of git's own in Kuvo's folder) whose changes take `slow` seconds each to read. */
async function two(t, slow, made = 0) {
  const { computer: another, relay, leases } = await bench(t);
  const main = await another("Studio");
  const ask = main.connect(await main.start().ready());
  const { setup } = (await ask("GET", "kuvo/setup")).json;
  const offer = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "app" });
  assert.equal(offer.status, 201, offer.text);
  await until(() => leases.leaseFor(setup), "Studio should lead its setup");
  const here = await computer(t, { relay, code: offer.json.code });
  const git = execFileSync("sh", ["-c", "command -v git"], { encoding: "utf8" }).trim();
  const project = path.join(here.account, "projects/app"), tree = here.path("data/opencode/worktree/a1b2c3/calm-river");
  const run = (...args) => execFileSync(git, ["-c", "user.name=T", "-c", "user.email=t@example.com", ...args], { cwd: project, stdio: "pipe" });
  run("init", "-q"), run("add", "-A"), run("commit", "-qm", "All");
  if (!made) run("worktree", "add", "-q", "-b", "kuvo/part", tree);
  const resident = await here.listener(undefined, "the keeper should start Kuvo");
  for (let at = 0; at < made; at++) {
    const added = await request(resident, "POST", "kuvo/worktrees", { project }, headers, 45000);
    assert.equal(added.status, 200, added.text);
  }
  const looks = path.join(here.tools, "looks");
  write(looks, "");
  write(path.join(here.tools, "git"), `#!/bin/sh\ncase "$*" in *"status --porcelain"*) echo began >>'${looks}'; sleep ${slow}; echo ended >>'${looks}';; esac\nexec '${git}' "$@"\n`, { mode: 0o700 });
  const members = async () => (await ask("GET", "kuvo/setup")).json.computers.length;
  assert.equal(await members(), 2);
  return { here, resident, members, looks: which => fs.readFileSync(looks, "utf8").split("\n").filter(line => line === which).length };
}
const linux = { ...unix, skip: process.platform !== "linux" && "Only Linux has an uninstall in a terminal" };

test("a Kuvo that takes over a minute to say what removing it does is still the one asked, so its other computers know", linux, async t => {
  const { here, members } = await two(t, 70);
  const asked = here.uninstall("keep-data"), { code } = await asked.exited;
  assert.equal(code, 0, `${asked.log()}\n${here.notes()}`);
  assert.match(asked.log(), /Kuvo is looking for work in its worktrees/, "it says what takes so long");
  assert.ok(fs.existsSync(here.path("run/removed.json")), here.notes());
  assert.equal(await members(), 1, "the other computer was told");
});

test("a Kuvo that starts again while it's asked what removing it does is asked again, and looks at several worktrees at once", linux, async t => {
  const { here, resident, members, looks } = await two(t, 5, 4);
  const asked = here.uninstall("keep-data");
  await until(() => looks("began") >= 4, () => `it should look at them all\n${asked.log()}\n${here.notes()}`, 60000);
  assert.equal(looks("ended"), 0, "it looked at one after another");
  process.kill(resident.pid, "SIGKILL");
  const { code } = await asked.exited;
  assert.equal(code, 0, `${asked.log()}\n${here.notes()}`);
  assert.equal(await members(), 1, "the other computer was told");
});

test("a Kuvo that runs but never answers isn't removed behind its back", linux, async t => {
  const { here, resident, members } = await two(t, 0);
  await here.started.stop();
  process.kill(resident.pid, "SIGSTOP");
  try {
    const asked = here.uninstall("all-data"), { code } = await asked.exited;
    assert.equal(code, 1, asked.log());
    assert.match(asked.log(), /Kuvo runs here but doesn’t answer, so nothing was removed\. Stop it with “sh .*kuvo-start off”/);
  } finally { process.kill(resident.pid, "SIGCONT"); }
  assert.ok(alive(resident.pid));
  assert.equal(fs.readFileSync(here.path("workspace/notes.md"), "utf8"), "kept work");
  assert.equal(await members(), 2);
});

/** A Mac's own Kuvo, its app opened, with a `crontab` the system doesn't let run. (Its rescue job is never
 * there in a test's account, as after a removal that got that far.) */
async function ownMac(t) {
  const here = await mac(t), crontab = path.join(here.account, "tools/crontab");
  here.open();
  const plist = path.join(here.account, "Library/LaunchAgents/run.kuvo.code.machine.plist"), loaded = path.join(here.account, "launchd/loaded");
  write(crontab, "#!/bin/sh\necho no crontab >&2; exit 1\n", { mode: 0o600 });
  write(path.join(here.home, "workspace/notes.md"), "kept work");
  // (As the app says where it is, each time it opens.)
  write(path.join(here.bundle, "Contents/Info.plist"), `<plist version="1.0"><dict>${Object.entries({ CFBundleIdentifier: "run.kuvo.code.deleted-fixture", CFBundleShortVersionString: "0.8.0", CFBundleExecutable: "Fixture" })
    .map(([key, value]) => `<key>${key}</key><string>${value}</string>`).join("")}</dict></plist>`);
  write(path.join(here.home, "app/where"), here.bundle + "\n");
  return { ...here, plist, loaded, resident: await here.answers(),
    allow: () => fs.chmodSync(crontab, 0o700),
    async remove(record, choice) {
      const asked = await request(record, "POST", "kuvo/removal", { choice }, headers);
      assert.equal(asked.status, 202, asked.text);
      const program = path.join(here.root, "release/kuvo-install-bin");
      const ended = launch(program, ["removal-ended", choice], here.env, here.account, "pipe");
      let said = "";
      ended.child.stdout.on("data", part => { said += part; });
      await ended.exited;
      return JSON.parse(said);
    },
  };
}

for (const choice of ["keep", "all"]) test(`a Mac's Kuvo runs again after a removal that can't go on, and the next one finishes: ${choice}`, onMac, async t => {
  const here = await ownMac(t);
  const refused = await here.remove(here.resident, choice);
  assert.equal(refused.result, "failed", JSON.stringify(refused));
  assert.match(refused.message, /^Kuvo’s startup entries couldn’t be removed\. Nothing was deleted\. To try again, /);
  const again = await here.answers(here.resident.pid);
  const sheet = (await request(again, "GET", "kuvo/removal", undefined, headers)).json;
  assert.equal(sheet.problem, "Removing Kuvo here didn’t finish: Kuvo’s startup entries couldn’t be removed. Nothing was deleted. Choose again to go on with it.");
  assert.ok(fs.existsSync(here.plist) && fs.existsSync(here.loaded), "it starts at login too");
  assert.equal(fs.readFileSync(path.join(here.home, "workspace/notes.md"), "utf8"), "kept work");
  here.allow();
  // (With one choice, launchd has the job and its file is gone: another way a removal can have been cut short.)
  if (choice === "keep") fs.rmSync(here.plist);
  assert.equal((await here.remove(again, choice)).result, "done");
  assert.equal(fs.existsSync(here.plist) || fs.existsSync(here.loaded), false, "nothing starts it any more");
  await until(() => !here.ours().length, "nothing of it should run", 30000);
  assert.equal(fs.existsSync(path.join(here.home, "workspace/notes.md")), choice === "keep");
  assert.equal(fs.existsSync(here.bundle), false, "the app is in the Trash");
});
