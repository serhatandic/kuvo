// Installing coding agents, as every client sees it: the install is the box's, so it goes on when
// whoever asked stops waiting, each agent's row says how it stands, asking again joins it, and only a
// cancel ends it. Real: the box. Stand-ins: the makers' installers, which finish when the case says.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { request, until, write } from "./adapter.mjs";
import { scriptedCodex } from "./codex.mjs";

const headers = { "x-kuvo-from": "app" };
const alive = pid => { try { process.kill(pid, 0); return true; } catch { return false; } };

test("installs go on with nobody waiting, are joined rather than run twice, and end only when cancelled", {
  skip: process.platform === "win32", timeout: 90000,
}, async t => {
  const box = await scriptedCodex();
  t.after(() => box.close());
  const local = path.join(box.root, ".local/bin"), said = name => path.join(box.root, name);
  // Each maker's script, by its address: it notes that it ran, then waits for the case.
  write(path.join(local, "curl"), `#!/bin/sh
case "$2" in *claude.ai*) name=claude ;; *antigravity*) name=agy ;; *) exit 2 ;; esac
cat <<INSTALL
echo \\$\\$ >>"$HOME/$name-runs"
while [ ! -f "$HOME/$name-ends" ]; do sleep 0.05; done
[ "\\$(cat "$HOME/$name-ends")" = good ] || exit 1
printf '#!/bin/sh\\necho 1.0.0\\n' >"$HOME/.local/bin/$name"; chmod 700 "$HOME/.local/bin/$name"
INSTALL
`, { mode: 0o700 });
  write(said("login-shell"), `#!/bin/sh\nexport PATH="$HOME/.local/bin:/usr/bin:/bin"\nexec /bin/sh -c "$2"\n`, { mode: 0o700 });
  box.env.SHELL = said("login-shell");
  const listener = await box.start();
  const runs = name => { try { return fs.readFileSync(said(`${name}-runs`), "utf8").trim().split("\n").map(Number); } catch { return []; } };
  const install = (id, query = "", timeout = 30000) => request(listener, "POST", `kuvo/agents/api/integration/${id}/install${query}`, {}, headers, timeout);
  const row = async id => {
    const catalog = await request(listener, "GET", "kuvo/accounts/catalog?agents=1", undefined, headers, 30000);
    assert.equal(catalog.status, 200, catalog.text);
    return catalog.json.agents.find(row => row.id === id);
  };
  const standing = async id => (await row(id)).metadata.programInstall;
  assert.equal((await row("claude-code")).state, "notInstalled");

  // Two at once, each asker gone before its install ends.
  for (const [id, name] of [["claude-code", "claude"], ["antigravity", "agy"]]) {
    const leaves = new AbortController();
    const asked = install(id, "", leaves.signal).catch(() => "left");
    await until(() => runs(name).length === 1, `${name}'s installer never ran.`);
    leaves.abort();
    assert.equal(await asked, "left");
  }
  for (const id of ["claude-code", "antigravity"]) assert.deepEqual(await standing(id), { state: "installing" }, id);
  const tab = (await request(listener, "GET", "kuvo/settings/accounts", undefined, headers, 30000)).text;
  assert.match(tab, /"busy":"Installing…"/);

  // Asked again, by a new window: the same install, to its end.
  const again = install("claude-code"), joined = install("claude-code", "?join=1");
  write(said("claude-ends"), "good");
  for (const answer of [await again, await joined]) assert.equal(answer.json.data.installed, true, answer.text);
  assert.equal(runs("claude").length, 1, "Installed once.");
  assert.notEqual((await row("claude-code")).state, "notInstalled");
  assert.equal(await standing("claude-code"), undefined);

  // The other goes on by itself, until it's cancelled.
  assert.deepEqual(await standing("antigravity"), { state: "installing" });
  const waits = install("antigravity", "?join=1");
  const [pid] = runs("agy");
  assert.ok(alive(pid));
  const cancelled = await request(listener, "DELETE", "kuvo/agents/api/integration/antigravity/install", undefined, headers, 30000);
  assert.equal(cancelled.status, 200, cancelled.text);
  assert.equal(alive(pid), false, "Its installer is stopped.");
  assert.deepEqual((await waits).json.data, { installed: false, cancelled: true });
  assert.equal((await row("antigravity")).state, "notInstalled");
  assert.equal(await standing("antigravity"), undefined, "Given up is no failure.");
  assert.equal((await install("antigravity", "?join=1")).json.data.installed, false);
  assert.equal(runs("agy").length, 1, "Waiting for one never starts one.");

  // One that fails says so to whoever looks later, until it's tried again.
  write(said("agy-ends"), "bad");
  const failed = (await install("antigravity")).json.data;
  assert.equal(failed.message, "Antigravity’s installer reported an error. Try again.");
  assert.match(failed.details, /^To install it yourself, run “curl .*” in a terminal\./);
  assert.deepEqual(await standing("antigravity"), { state: "failed", message: failed.message, reason: "installer", details: failed.details });
  assert.match((await row("antigravity")).line, /^Couldn’t be installed on /);
  write(said("agy-ends"), "good");
  assert.equal((await install("antigravity")).json.data.installed, true);
  assert.equal(await standing("antigravity"), undefined);
});

/** A box whose makers' installers do what the case's own scripts say, with short limits. */
async function installers(t, scripts) {
  const box = await scriptedCodex();
  t.after(() => box.close());
  const local = path.join(box.root, ".local/bin"), said = name => path.join(box.root, name);
  write(path.join(local, "curl"), `#!/bin/sh
case "$2" in *claude.ai*) name=claude ;; *antigravity*) name=agy ;; *opencode*) name=opencode ;; *) exit 2 ;; esac
cat <<INSTALL
echo \\$\\$ >>"$HOME/$name-runs"
. "$HOME/$name-installer"
printf '#!/bin/sh\\necho 1.0.0\\n' >"$HOME/.local/bin/$name"; chmod 700 "$HOME/.local/bin/$name"
INSTALL
`, { mode: 0o700 });
  write(said("login-shell"), `#!/bin/sh\nexport PATH="$HOME/.local/bin:/usr/bin:/bin"\nexec /bin/sh -c "$2"\n`, { mode: 0o700 });
  // A connection that stopped (its curl waits for ever) and a slow one: a file one process keeps adding to.
  const stuck = `sleep 600`;
  const slow = `part=$(head -c 9000 /dev/zero | tr '\\0' x); for n in 1 2 3 4 5 6 7 8 9 10 11 12; do printf %s "$part" >>"$HOME/$$-loaded"; sleep 0.5; done`;
  for (const [name, script] of Object.entries(scripts({ stuck, slow }))) write(said(`${name}-installer`), script + "\n");
  Object.assign(box.env, { SHELL: said("login-shell"), KUVO_TEST_STANDS_STILL_MS: "3000" });
  let listener = await box.start();
  const row = async id => (await request(listener, "GET", "kuvo/accounts/catalog?agents=1", undefined, headers, 30000)).json.agents.find(row => row.id === id);
  return {
    box, said, row,
    request: (method, path) => request(listener, method, path, undefined, headers, 30000),
    runs: name => { try { return fs.readFileSync(said(`${name}-runs`), "utf8").trim().split("\n").map(Number); } catch { return []; } },
    install: async (id, query = "") => (await request(listener, "POST", `kuvo/agents/api/integration/${id}/install${query}`, {}, headers, 60000)).json.data,
    cancel: id => request(listener, "DELETE", `kuvo/agents/api/integration/${id}/install`, undefined, headers, 30000),
    standing: async id => (await row(id)).metadata.programInstall,
    restart: async () => { await box.crash(); listener = await box.start(); },
  };
}

test("who can be signed in to through OpenCode is listed before OpenCode is installed, where that's asked for", {
  skip: process.platform === "win32", timeout: 60000,
}, async t => {
  const { request } = await installers(t, () => ({}));
  const listed = async query => {
    const said = (await request("GET", `kuvo/accounts/catalog${query}`)).json;
    assert.equal(said.agents.find(row => row.id === "opencode-agent").state, "notInstalled");
    return said.engine.filter(row => row.id !== "github-work-queue");
  };
  assert.deepEqual(await listed(""), [], "Accounts lists nobody it can't sign in to yet.");
  const ahead = await listed("?ahead=1");
  const offers = id => ahead.filter(row => row.id === id).map(row => [row.state, row.plan, ...row.actions.map(action => action.label)]);
  assert.deepEqual(offers("github-copilot"), [["signedOut", true, "Sign In"]]);
  assert.deepEqual(offers("zai-coding-plan"), [["signedOut", false, "Add Key"]]);
  assert.deepEqual(offers("claude-agent"), [], "Claude Code runs Claude's plans itself.");
});

test("an install that stands still ends with why, and a slow one has all the time it needs", {
  skip: process.platform === "win32", timeout: 120000,
}, async t => {
  const { said, runs, install, standing, cancel } = await installers(t, ({ stuck, slow }) => ({ claude: slow, agy: stuck }));
  // Side by side: the slow one takes twice as long as one may stand still.
  const slow = install("claude-code"), stuck = install("antigravity");
  assert.equal((await slow).installed, true, "Slow, and moving the whole time.");
  assert.equal(runs("claude").length, 1);
  // The other was tried once more by itself, after the one beside it.
  await until(async () => (await standing("antigravity"))?.step === "again" && runs("agy").length === 2, "It never tried again.", 20000);
  const failed = await stuck;
  assert.equal(failed.message, "The Antigravity install stopped moving. Check the connection, then try again.");
  assert.equal(failed.reason, "stalled");
  for (const pid of runs("agy")) assert.equal(alive(pid), false, "Nothing of it is left.");

  // Try Again, Cancel and Try Again, straight after each other.
  const tried = install("antigravity");
  await until(() => runs("agy").length === 3, "Try Again never ran it.");
  assert.deepEqual(await standing("antigravity"), { state: "installing" });
  assert.equal((await cancel("antigravity")).status, 200);
  assert.equal((await tried).cancelled, true);
  write(said("agy-installer"), "\n");
  assert.equal((await install("antigravity")).installed, true);
  assert.equal(await standing("antigravity"), undefined);
});

test("an install Kuvo was restarted in the middle of starts again once, and then says so", {
  skip: process.platform === "win32", timeout: 120000,
}, async t => {
  const { box, said, runs, install, standing, restart } = await installers(t, () => ({ claude: `while [ ! -f "$HOME/claude-ends" ]; do sleep 0.05; done` }));
  install("claude-code").catch(() => {});
  await until(() => runs("claude").length === 1, "Its installer never ran.");
  const marker = path.join(box.home, "run/agents/installs/claude.json");
  const noted = () => { try { return JSON.parse(fs.readFileSync(marker, "utf8")).installer; } catch { return undefined; } };
  await until(noted, "It was never noted.");
  const first = noted().pid;
  await restart();
  await until(() => runs("claude").length === 2, "It never went on.");
  assert.equal(alive(runs("claude")[0]), false, "The one left running is stopped first.");
  assert.deepEqual(await standing("claude-code"), { state: "installing" });
  // A second time: it says so, and Try Again works.
  await until(() => noted() && noted().pid !== first, "The second was never noted.");
  await restart();
  await until(async () => (await standing("claude-code"))?.state === "failed", "It never said so.");
  assert.equal((await standing("claude-code")).message, "Kuvo started over while Claude Code was installing. Try again.");
  await until(() => !alive(runs("claude")[1]), "The second is still running.");
  assert.equal(runs("claude").length, 2);
  write(said("claude-ends"), "");
  assert.equal((await install("claude-code")).installed, true);
  assert.equal(fs.existsSync(marker), false);
});

test("OpenCode is found where its installer puts it, on no PATH too, and a failed one's details leave out its progress", {
  skip: process.platform === "win32", timeout: 60000,
}, async t => {
  const { box, said, install, standing, row } = await installers(t, () => ({ opencode: "" }));
  const bin = path.join(box.root, ".opencode/bin");
  write(said("opencode-program"), `#!/bin/sh
case "$1" in --version) echo 2.6.7 ;; serve) echo "--hostname --port" ;; api) echo "GET an operation" ;; esac
`);
  // As its installer loads it with a bar, and says it knows no settings of this shell's.
  const loads = `printf '##  10%%\\r####  60%%\\r######  100%%\\n' >&2; echo "No config file found for this shell."`;
  write(said("opencode-installer"), `${loads}; exit 1\n`);
  const failed = await install("opencode-agent");
  assert.equal(failed.message, "OpenCode’s installer reported an error. Try again.");
  assert.ok(failed.details.endsWith("terminal.\n\n######  100%\n\nNo config file found for this shell."), JSON.stringify(failed.details));
  write(said("opencode-installer"), `${loads}; mkdir -p "${bin}"; cp "$HOME/opencode-program" "${bin}/opencode"; chmod 700 "${bin}/opencode"; exit 0\n`);
  const done = await install("opencode-agent");
  assert.deepEqual([done.installed, done.version, done.message], [true, "2.6.7", undefined], JSON.stringify(done));
  assert.equal(await standing("opencode-agent"), undefined);
  assert.notEqual((await row("opencode-agent")).state, "notInstalled");
});

test("an install that goes on after a restart finds what its installer wrote, only in the home folder too", {
  skip: process.platform === "win32", timeout: 90000,
}, async t => {
  const waits = name => `while [ ! -f "$HOME/${name}-ends" ]; do sleep 0.05; done`;
  const { box, said, runs, install, standing, row, restart } = await installers(t, () => ({ claude: waits("claude"), opencode: "" }));
  const bin = path.join(box.root, ".opencode/bin");
  write(said("opencode-program"), `#!/bin/sh
case "$1" in --version) echo 2.6.7 ;; serve) echo "--hostname --port" ;; api) echo "GET an operation" ;; esac
`);
  write(said("opencode-installer"), `${waits("opencode")}; mkdir -p "${bin}"; cp "$HOME/opencode-program" "${bin}/opencode"; chmod 700 "${bin}/opencode"; exit 0\n`);
  const agents = { claude: "claude-code", opencode: "opencode-agent" };
  for (const id of Object.values(agents)) install(id).catch(() => {});
  for (const name of Object.keys(agents)) await until(() => runs(name).length === 1, `${name}'s installer never ran.`);
  await restart();
  for (const [name, id] of Object.entries(agents)) {
    await until(() => runs(name).length === 2, `${name} never went on.`);
    const joined = install(id, "?join=1");
    write(said(`${name}-ends`), "");
    const done = await joined;
    assert.deepEqual([done.installed, done.message], [true, undefined], JSON.stringify(done));
    assert.equal(await standing(id), undefined);
    assert.notEqual((await row(id)).state, "notInstalled", `${id} is there at once.`);
  }
  assert.equal(fs.existsSync(path.join(box.home, "run/agents/installs/halves.json")), false);
});

test("half a program an install left is not installed: offered again, and said why, after a failure, a cancel and a restart", {
  skip: process.platform === "win32", timeout: 90000,
}, async t => {
  const { box, said, runs, install, standing, row, cancel, restart } = await installers(t, () => ({ agy: "" }));
  const agy = path.join(box.root, ".local/bin/agy"), asked = said("agy-asked");
  // Its installer copies straight to where the program goes, and ends or hangs halfway.
  const half = `printf '#!/bin/sh\\necho asked >>"${asked}"; exit 1\\n' >"${agy}"; chmod 700 "${agy}"`;
  const missing = async why => {
    const now = await row("antigravity");
    assert.deepEqual([now.state, now.actions.map(action => action.id).includes("install")], ["notInstalled", true], why);
  };
  write(said("agy-installer"), `${half}; echo "No space left on device" >&2; exit 1\n`);
  let ended = await install("antigravity");
  assert.deepEqual([ended.installed, ended.reason], [false, "noRoom"], JSON.stringify(ended));
  await missing("After a failure.");
  ended = await install("antigravity");
  assert.deepEqual([ended.installed, ended.reason, runs("agy").length], [false, "noRoom", 2], "Try Again runs its installer again.");
  // Known by its file: the rows never run it again.
  const times = () => fs.readFileSync(asked, "utf8").length, before = times();
  for (let n = 0; n < 3; n++) await missing("Asked again.");
  assert.equal(times(), before);

  // Its installer says all is well, and it isn't.
  write(said("agy-installer"), `${half}; exit 0\n`);
  ended = await install("antigravity");
  assert.deepEqual([ended.installed, ended.message], [false, "Antigravity didn’t pass its check after the download. Try again."]);

  // Given up halfway.
  write(said("agy-installer"), `${half}; sleep 600\n`);
  let going = install("antigravity");
  await until(() => runs("agy").length === 4, "It never ran.");
  await until(async () => fs.existsSync(agy), "It never got halfway.");
  assert.equal((await row("antigravity")).state, "notInstalled", "While it's being written.");
  assert.equal((await cancel("antigravity")).status, 200);
  assert.equal((await going).cancelled, true);
  await missing("After a cancel.");
  await restart();
  await missing("And by the next box.");

  // Cut off by a restart, twice.
  install("antigravity").catch(() => {});
  const noted = () => { try { return JSON.parse(fs.readFileSync(path.join(box.home, "run/agents/installs/antigravity.json"), "utf8")).installer?.pid; } catch { return undefined; } };
  await until(() => runs("agy").length === 5 && noted(), "It never ran again.");
  const first = noted();
  await restart();
  await until(() => runs("agy").length === 6, "It never went on.");
  await until(() => { const now = noted(); return now && now !== first; }, "It was never noted.");
  await restart();
  await until(async () => (await standing("antigravity"))?.state === "failed", "It never said so.");
  await missing("After a second restart.");
  assert.equal((await standing("antigravity")).message, "Kuvo started over while Antigravity was installing. Try again.");

  write(said("agy-installer"), "\n");
  ended = await install("antigravity");
  assert.deepEqual([ended.installed, ended.version], [true, "1.0.0"], JSON.stringify(ended));
  assert.notEqual((await row("antigravity")).state, "notInstalled");
  assert.equal(fs.existsSync(path.join(box.home, "run/agents/installs/halves.json")), false);

});

test("half a program from before this version, which can't even start, is offered to be installed", {
  skip: process.platform === "win32", timeout: 60000,
}, async t => {
  const { box, said, install, row, restart } = await installers(t, () => ({ agy: "" }));
  const agy = path.join(box.root, ".local/bin/agy");
  const whole = fs.openSync(process.env.KUVO_BOX_BIN, "r"), half = Buffer.alloc(300_000);
  fs.readSync(whole, half);
  fs.closeSync(whole);
  write(agy, half, { mode: 0o700 });
  await restart();
  await until(async () => (await row("antigravity")).state === "notInstalled", "It still counts.", 20000);
  assert.ok((await row("antigravity")).actions.some(action => action.id === "install"));
  // One that starts, and ends without a version for a reason of its own, may be someone's: it stays.
  write(agy, "#!/bin/sh\nexit 1\n", { mode: 0o700 });
  await restart();
  await row("antigravity");
  // Wait past the second start check. An executable that exits on its own must stay listed.
  await new Promise(done => setTimeout(done, 4000));
  assert.notEqual((await row("antigravity")).state, "notInstalled");
  // Asked for by hand it's settled: that one is none, and its installer runs.
  assert.equal((await install("antigravity")).version, "1.0.0");
  assert.ok(fs.existsSync(said("agy-runs")));
});

test("a program the system killed as it was looked at is there again when Kuvo starts and when someone needs it", {
  skip: process.platform === "win32", timeout: 60000,
}, async t => {
  const { box, said, row, restart, request: ask } = await installers(t, () => ({ agy: "" }));
  const short = said("memory-is-short"), agy = path.join(box.root, ".local/bin/agy");
  const there = async () => (await row("antigravity")).state !== "notInstalled";
  const refresh = () => ask("GET", "kuvo/agents/api/integration?fresh=1");
  // (One look serves the reads of a while: long but in the last, which only reads the accounts.)
  for (const [version, needs, serves] of [["2.0.0", restart, 600000], ["2.1.0", refresh, 600000], ["2.2.0", () => {}, 500]]) {
    box.env.KUVO_TEST_LOOKS_AGAIN_MS = String(serves);
    // As one just updated, on a computer out of memory.
    write(short, "");
    write(agy, `#!/bin/sh\n[ ! -f "${short}" ] || kill -9 $$\necho ${version}\n`, { mode: 0o700 });
    await restart();
    await until(async () => !await there(), "It was never found wanting.", 15000);
    // A late scan must not put the killed executable back in the list.
    await new Promise(done => setTimeout(done, 700));
    assert.equal(await there(), false, "Still killed.");
    fs.rmSync(short);
    await needs();
    await until(there, `It stayed hidden: ${version}.`, 5000);
    await until(async () => (await row("antigravity")).metadata.version === version, "Its version was never read.");
  }
});

test("a session finds its agent's program again that the system killed as it was looked at", {
  skip: process.platform === "win32", timeout: 60000,
}, async t => {
  const { box, said, row, restart } = await installers(t, () => ({}));
  const short = said("memory-is-short"), codex = path.join(box.root, ".local/bin/codex"), id = "ses_memoryWasShort";
  box.env.KUVO_TEST_LOOKS_AGAIN_MS = "600000";
  box.seed(id);
  box.script("Hello", [["item/completed", { item: { type: "agentMessage", id: "m1", text: "Hello yourself." } }]]);
  write(short, "");
  const [first, ...rest] = fs.readFileSync(codex, "utf8").split("\n");
  write(codex, [first, `if (process.argv[2] === "--version" && require("node:fs").existsSync(${JSON.stringify(short)})) process.kill(process.pid, "SIGKILL");`, ...rest].join("\n"), { mode: 0o700 });
  await restart();
  await until(async () => (await row("codex-cli")).state === "notInstalled", "It was never found wanting.", 15000);
  // Keep the simulated memory pressure through any late version check.
  await new Promise(done => setTimeout(done, 700));
  fs.rmSync(short);
  await box.prompt(id, "Hello");
  assert.match(JSON.stringify(await box.idles(id)), /Hello yourself/);
  assert.deepEqual(box.sent("turn/start").map(turn => turn.params.model), ["gpt-test"]);
  assert.notEqual((await row("codex-cli")).state, "notInstalled");
});

test("while an install ends, no row says the agent isn't there with nothing under way", {
  skip: process.platform === "win32", timeout: 60000,
}, async t => {
  const { said, runs, install, row } = await installers(t, () => ({ claude: 'while [ ! -f "$HOME/claude-ends" ]; do sleep 0.02; done' }));
  const going = install("claude-code");
  await until(() => runs("claude").length === 1, "It never ran.");
  let ended = false;
  const seen = [];
  const reads = Array.from({ length: 12 }, async (_, n) => {
    await new Promise(done => setTimeout(done, n * 15));
    while (!ended) seen.push(await row("claude-code"));
  });
  await new Promise(done => setTimeout(done, 300));
  write(said("claude-ends"), "");
  assert.equal((await going).installed, true);
  ended = true;
  await Promise.all(reads);
  assert.deepEqual(seen.filter(row => row.state === "notInstalled" && !row.metadata.programInstall).length, 0, `of ${seen.length}`);
});
