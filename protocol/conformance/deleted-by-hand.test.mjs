// Part of Kuvo deleted in Finder on a Mac, its background part still running or not, and the app opened
// again: each first start works. The release is signed by the test, the box and its keeper are real, and
// launchd and Kuvo Helper are stand-ins that start and stop them as the real ones do.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { gzipSync } from "node:zlib";
import { boxBinary, isolatedEnv, localRelay, readJSON, request, scratch, until, write } from "./adapter.mjs";
import { digest, encode, envelope, keypair, releaseProgram, target } from "./install-media.mjs";

const onMac = { timeout: 600000, skip: process.platform !== "darwin" && "Kuvo Helper runs Kuvo on a Mac only." };
const resource = name => fs.readFileSync(new URL(`../../box/resources/${name}`, import.meta.url), "utf8");
const alive = pid => { try { process.kill(pid, 0); return true; } catch { return false; } };
const id = "run.kuvo.code.deleted-fixture";

// What the real one does while it keeps the box: its keeper, and the resident, whose secrets come on
// an input that stays open.
const helper = `#!/bin/sh
home=$3
echo $$ >>"$HOME/helpers"
trap 'kill $keeper $serve 2>/dev/null; wait; exit 0' TERM
/bin/sh "$home/bin/kuvo-start" keep </dev/null >/dev/null 2>&1 & keeper=$!
pipe="$HOME/helper-secrets.$$"; mkfifo "$pipe"; exec 3<>"$pipe"
/bin/sh "$home/bin/kuvo-start" serve --resident <"$pipe" 3>&- >/dev/null 2>&1 & serve=$!
printf '{"formatVersion":1,"password":"fixture-helper","renews":true}\\n' >&3
while :; do sleep 1 & wait $!; done
`;
const launchctl = `#!/bin/sh
state="$HOME/launchd"; mkdir -p "$state"
case "$2" in pid/*) exit 0 ;; esac
helper="$HOME/.kuvo-code/bin/Kuvo Helper.app/Contents/MacOS/Kuvo Helper"
runs() { p=$(cat "$state/pid" 2>/dev/null) && kill -0 "$p" 2>/dev/null; }
start() { runs || { "$helper" keep --home "$HOME/.kuvo-code" </dev/null >/dev/null 2>&1 & echo $! >"$state/pid"; }; }
case "$1:$2" in *:*.permissions) exit 113 ;; esac
case "$1" in
  print) [ -f "$state/loaded" ] || exit 113; if runs; then echo "state = running"; echo "pid = $p"; else echo "state = waiting"; fi ;;
  bootstrap) : >"$state/loaded"; start ;;
  kickstart) [ -f "$state/loaded" ] || exit 113; start ;;
  bootout) rm -f "$state/loaded"; if runs; then kill "$p"; while kill -0 "$p" 2>/dev/null; do sleep 0.1; done; fi ;;
esac
exit 0
`;

async function mac(t) {
  const binary = boxBinary(), root = fs.realpathSync(scratch()), relay = await localRelay();
  const base = isolatedEnv(root), account = base.HOME, home = path.join(account, ".kuvo-code");
  const release = path.join(root, "release"), tree = path.join(root, "tree"), tools = path.join(account, "tools");
  const bundle = path.join(account, "Applications/Fixture.app"), helperBundle = path.join(tree, "bin/Kuvo Helper.app");
  const plist = (id, extra = "") => `<?xml version="1.0" encoding="UTF-8"?>\n<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>${id}</string>${extra}</dict></plist>`;
  const app = () => write(path.join(bundle, "Contents/Info.plist"), plist(id));
  app();
  write(path.join(helperBundle, "Contents/MacOS/Kuvo Helper"), helper, { mode: 0o700 });
  write(path.join(helperBundle, "Contents/Info.plist"), plist(`${id}.box`, "<key>CFBundleExecutable</key><string>Kuvo Helper</string><key>CFBundlePackageType</key><string>APPL</string>"));
  const signed = spawnSync("/usr/bin/codesign", ["--force", "--sign", "-", helperBundle], { encoding: "utf8" });
  assert.equal(signed.status, 0, signed.stderr);
  const inBundle = fs.readdirSync(helperBundle, { recursive: true }).filter(name => fs.statSync(path.join(helperBundle, name)).isFile());
  const version = "0.8.0", engine = "2.2.6";
  const files = { "bin/kuvo-box": fs.readFileSync(releaseProgram(binary)), "bin/box-version": version + "\n",
    "bin/kuvo-start": resource("keeper/kuvo-start").replaceAll("@ENGINE@", engine), "bin/kuvo-setsid": resource("keeper/kuvo-setsid"),
    "config/opencode/plugins/kuvo-code.js": "export {}\n" };
  for (const [name, bytes] of Object.entries(files)) write(path.join(tree, name), bytes, { mode: 0o700 });
  write(path.join(tree, "box.json"), encode({ kuvo: "box/1", version, launch: "rust", engine,
    files: Object.fromEntries(Object.entries(files).map(([name, bytes]) => [name, digest(bytes)])),
    bundles: { "bin/Kuvo Helper.app": Object.fromEntries(inBundle.map(name => [name, digest(fs.readFileSync(path.join(helperBundle, name)))])) } }));
  const tar = path.join(root, "pack.tar");
  assert.equal(spawnSync("tar", ["cf", tar, "-C", tree, "box.json", "bin", "config"]).status, 0);
  const pack = gzipSync(fs.readFileSync(tar), { level: 1 }), key = keypair();
  const reference = { url: "https://example.invalid/box.tar.gz", sha256: digest(pack) };
  write(path.join(release, "box.tar.gz"), pack);
  write(path.join(release, "boxes.json"), encode(envelope({ kuvo: "box/1", version, engine, spreads: true, launch: "rust", pack: reference, packs: { [target]: reference } }, key)));
  fs.copyFileSync(new URL("../../box/resources/install/kuvo-install", import.meta.url), path.join(release, "kuvo-install"));
  fs.copyFileSync(releaseProgram(binary), path.join(release, "kuvo-install-bin"));
  write(path.join(tools, "launchctl"), launchctl, { mode: 0o700 });
  write(path.join(tools, "caffeinate"), "#!/bin/sh\nexit 0\n", { mode: 0o700 });
  const env = { ...base, PATH: `${tools}:${base.PATH}`, KUVO_TEST_UNINSTALL_TOOLS: tools, KUVO_TEST_RELEASE_KEY: key.key, KUVO_TEST_KEEP_ROUND: "1",
    KUVO_SANDBOX: "off", KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_PRICE_FEEDS: "off", KUVO_TEST_RELAY: relay.url, KUVO_RELAY_URL: relay.url };
  const ask = verb => {
    const said = spawnSync("/bin/sh", [path.join(release, "kuvo-install"), verb, "--app", bundle], { cwd: account, env, encoding: "utf8", timeout: 240000 });
    assert.ifError(said.error);
    return { code: said.status, log: said.stderr, ...JSON.parse(said.stdout.trim().split("\n").at(-1)) };
  };
  // Everything started from this account's folder, for the end of the test.
  const ours = () => spawnSync("/bin/ps", ["-axww", "-o", "pid=,command="], { encoding: "utf8" }).stdout.split("\n")
    .filter(line => line.includes(home + "/")).map(line => Number(line.trim().split(" ")[0])).filter(pid => pid > 1 && pid !== process.pid);
  t.after(async () => {
    spawnSync(path.join(tools, "launchctl"), ["bootout", "all"], { env });
    for (const pid of ours()) try { process.kill(pid, "SIGKILL"); } catch {}
    await relay.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  });
  return {
    account, home, bundle, app, ask, ours, support: path.join(account, "Library/Application Support", id),
    helpers: () => fs.readFileSync(path.join(account, "helpers"), "utf8").trim().split("\n").map(Number),
    /** The app opening: what the installer says is to do, and that done. */
    open() {
      const status = ask("status");
      assert.equal(status.code, 0, JSON.stringify(status));
      if (!status.verb) return { verdict: status.verdict };
      const done = ask(status.verb);
      assert.deepEqual([done.code, done.result, done.started], [0, "done", true], `${status.verdict}: ${JSON.stringify(done)}`);
      return { verdict: status.verdict, ran: status.verb };
    },
    answers: earlier => until(async () => {
      try {
        const record = readJSON(path.join(home, "run/serve.json"));
        return record.pid !== earlier && (await request(record, "GET", "kuvo/info")).status === 200 && record;
      } catch { return false; }
    }, () => `Kuvo should answer\n${["serve.log", "keeper.log"].map(name => { try { return fs.readFileSync(path.join(home, "run", name), "utf8").slice(-2000); } catch { return `${name}: none`; } }).join("\n")}`, 150000),
  };
}

test("Kuvo goes on where only its app was deleted", onMac, async t => {
  const here = await mac(t);
  assert.deepEqual(here.open(), { verdict: "fresh", ran: "new" });
  const before = await here.answers();
  fs.rmSync(here.bundle, { recursive: true });
  here.app();
  assert.deepEqual(here.open(), { verdict: "ours" });
  assert.equal((await here.answers()).pid, before.pid, "it ran all along");
});

for (const how of ["put in the Trash", "erased"]) test(`Kuvo starts anew where its app and folder were ${how} while it ran`, onMac, async t => {
  const here = await mac(t);
  here.open();
  const before = await here.answers();
  write(path.join(here.home, "workspace/notes.md"), "deleted with it");
  fs.rmSync(here.bundle, { recursive: true });
  if (how === "erased") fs.rmSync(here.home, { recursive: true, force: true, maxRetries: 20, retryDelay: 50 });
  else { fs.mkdirSync(path.join(here.account, ".Trash")); fs.renameSync(here.home, path.join(here.account, ".Trash/.kuvo-code")); }
  const left = here.ours();
  assert.ok(alive(before.pid) && left.length, "its background part still runs");
  // (As it writes there, whatever comes to it.)
  write(path.join(here.home, "run/permissions.json"), "{}");
  here.app();
  assert.deepEqual(here.open(), { verdict: "fresh", ran: "new" });
  const after = await here.answers(before.pid);
  assert.deepEqual([...new Set([before.pid, ...left])].filter(alive), [], "nothing of the deleted one runs");
  assert.equal(new Set(here.helpers()).size, 2);
  assert.equal(here.helpers().filter(alive).length, 1);
  assert.equal(fs.existsSync(path.join(here.home, "workspace/notes.md")), false);
  assert.deepEqual(here.open(), { verdict: "ours" });
  assert.equal((await here.answers()).pid, after.pid);
});

test("Kuvo goes on where only the earlier app's folder was deleted", onMac, async t => {
  const here = await mac(t);
  here.open();
  const before = await here.answers();
  write(path.join(here.support, "Chats/c1/notes.md"), "an earlier app's");
  assert.equal(here.ask("status").verdict, "ours");
  fs.rmSync(here.support, { recursive: true });
  assert.deepEqual(here.open(), { verdict: "ours" });
  assert.equal((await here.answers()).pid, before.pid);
});

test("Kuvo starts anew where only its own folder was deleted, whatever else is in the earlier app's", onMac, async t => {
  const here = await mac(t);
  here.open();
  const before = await here.answers();
  write(path.join(here.support, ".DS_Store"), "Finder's");
  write(path.join(here.support, "Crashes/settings.dat"), "no session's");
  fs.mkdirSync(path.join(here.support, "Chats"));
  fs.rmSync(here.home, { recursive: true, force: true, maxRetries: 20, retryDelay: 50 });
  assert.deepEqual(here.open(), { verdict: "fresh", ran: "new" });
  await here.answers(before.pid);
  assert.equal(alive(before.pid), false);
});

test("an earlier Kuvo Code still moves over where a deleted Kuvo runs on", onMac, async t => {
  const here = await mac(t);
  here.open();
  const before = await here.answers();
  write(path.join(here.support, "Chats/c1/notes.md"), "the earlier app's work");
  fs.rmSync(here.home, { recursive: true, force: true, maxRetries: 20, retryDelay: 50 });
  write(path.join(here.home, "run/permissions.json"), "{}");
  assert.deepEqual(here.open(), { verdict: "app-07", ran: "move" });
  await here.answers(before.pid);
  assert.equal(fs.readFileSync(path.join(here.home, "chats/c1/notes.md"), "utf8"), "the earlier app's work");
  assert.equal(alive(before.pid), false);
});
