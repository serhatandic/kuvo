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
  assert.match(failed.message, /^Couldn’t install Antigravity\./);
  assert.deepEqual(await standing("antigravity"), { state: "failed", message: failed.message });
  assert.match((await row("antigravity")).line, /^Couldn’t be installed on /);
  write(said("agy-ends"), "good");
  assert.equal((await install("antigravity")).json.data.installed, true);
  assert.equal(await standing("antigravity"), undefined);
});
