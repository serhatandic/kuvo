// A Mac with the signed app's installer in it, in a folder of the test's own: the release is signed by the
// test, the box and its keeper are real, and launchd and Kuvo Helper are stand-ins that start and stop
// them as the real ones do.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { gzipSync } from "node:zlib";
import { boxBinary, isolatedEnv, localRelay, readJSON, request, scratch, until, write } from "./adapter.mjs";
import { generateRelease } from "./compat/generate.mjs";
import { digest, encode, envelope, keypair, releaseProgram, target } from "./install-media.mjs";

export const onMac = { timeout: 600000, skip: process.platform !== "darwin" && "Kuvo Helper runs Kuvo on a Mac only." };
const resource = name => fs.readFileSync(new URL(`../../box/resources/${name}`, import.meta.url), "utf8");
export const alive = pid => { try { process.kill(pid, 0); return true; } catch { return false; } };

// What the real one does while it keeps the box: its keeper, and the resident, whose secrets come on
// an input that stays open.
const helper = `#!/bin/sh
# (Its short runs for a move's keys: the earlier app's fixture has them.)
[ "$1" != keys ] || exec /bin/sh "$HOME/tools/helper-keys" "$@"
home=$3
echo $$ >>"$HOME/helpers"
trap 'kill $keeper $serve 2>/dev/null; wait; exit 0' TERM
/bin/sh "$home/bin/kuvo-start" keep </dev/null >/dev/null 2>&1 & keeper=$!
pipe="$HOME/helper-secrets.$$"; mkfifo "$pipe"; exec 3<>"$pipe"
/bin/sh "$home/bin/kuvo-start" serve --resident <"$pipe" 3>&- >/dev/null 2>&1 & serve=$!
printf '{"formatVersion":1,"password":"fixture-helper","renews":true}\\n' >&3
# (Turned off or paused, its keeper ends, and it stops Kuvo and goes with it.)
while :; do
  sleep 1 & wait $!
  if ! kill -0 $keeper 2>/dev/null && { [ -e "$home/run/off" ] || [ -e "$home/run/paused" ]; }; then kill $serve 2>/dev/null; wait $serve; exit 0; fi
done
`;
const launchctl = `#!/bin/sh
state="$HOME/launchd"; mkdir -p "$state"
case "$2" in pid/*) exit 0 ;; esac
helper="$HOME/.kuvo-code/bin/Kuvo Helper.app/Contents/MacOS/Kuvo Helper"
runs() { p=$(cat "$state/pid" 2>/dev/null) && kill -0 "$p" 2>/dev/null; }
start() { runs || { "$helper" keep --home "$HOME/.kuvo-code" </dev/null >/dev/null 2>&1 & echo $! >"$state/pid"; }; }
case "$1:$2" in *:*.permissions) exit 113 ;; esac
case "$1" in
  print) [ -f "$state/loaded" ] || exit 113; echo "program = $helper"; if runs; then echo "state = running"; echo "pid = $p"; else echo "state = waiting"; fi ;;
  bootstrap) : >"$state/loaded"; start ;;
  kickstart) [ -f "$state/loaded" ] || exit 113; start ;;
  bootout) rm -f "$state/loaded"; if runs; then kill "$p"; while kill -0 "$p" 2>/dev/null; do sleep 0.1; done; fi ;;
esac
exit 0
`;

/** `earlier`: makes an earlier Kuvo Code's account in the test's folder (`earlierMac`), and the new app
 * is put where that one was. */
export async function mac(t, { earlier } = {}) {
  const binary = boxBinary(), root = fs.realpathSync(scratch()), relay = await localRelay();
  const before = await earlier?.(root);
  const id = before ? path.basename(before.S) : "run.kuvo.code.deleted-fixture";
  const own = isolatedEnv(root), base = before ? { ...own, HOME: before.home, USERPROFILE: before.home } : own;
  const account = base.HOME, home = path.join(account, ".kuvo-code");
  const release = path.join(root, "release"), tree = path.join(root, "tree"), tools = path.join(account, "tools");
  const bundle = before?.bundle ?? path.join(account, "Applications/Fixture.app"), helperBundle = path.join(tree, "bin/Kuvo Helper.app");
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
  if (before) write(path.join(tools, "helper-keys"), before.helperKeys);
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
    before, env, relay, root,
    account, home, bundle, app, ask, ours, support: path.join(account, "Library/Application Support", id),
    helpers: () => fs.readFileSync(path.join(account, "helpers"), "utf8").trim().split("\n").map(Number),
    /** The installer's own processes. */
    movers: () => spawnSync("/bin/ps", ["-axww", "-o", "pid=,command="], { encoding: "utf8" }).stdout.split("\n")
      .filter(line => line.includes(release + "/kuvo-install")).map(line => Number(line.trim().split(" ")[0])),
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

/** 0.7.2's account as its own code left it: its app where it was installed, its folder and preferences,
 * and its keys in a Keychain that's two folders. Nothing of the new Kuvo's is there. */
export async function earlierMac(root) {
  const made = path.join(root, "earlier");
  await generateRelease("v0.7.2", made);
  const before = readJSON(path.join(made, "app-world.json"));
  const helper = "bin/Kuvo Helper.app/Contents/MacOS/Kuvo Helper";
  before.helperKeys = fs.readFileSync(path.join(before.release, helper), "utf8");
  fs.rmSync(before.K, { recursive: true });
  before.preferences = path.join(before.home, "Library/Preferences", path.basename(before.S) + ".plist");
  return before;
}

const date = "2026-10-01T10:00:00Z";
export const botSession = "ses_e1f290128ffeFZrAVqV9A0yaZp";

/** What a person had in 0.7.2 beside its sessions, each file as 0.7.2 wrote it. */
export function used(before, { machines = [] } = {}) {
  const json = (name, value) => write(path.join(before.S, name), JSON.stringify(value, null, 2));
  const folder = path.join(before.S, "bots/bot_a1");
  write(path.join(folder, "MEMORY.md"), "## Job\nStay watchful\n\n## Notes\nThe build is on Fridays.\n");
  write(path.join(folder, "workspace/notes.md"), "bot work");
  json("bots.json", [{
    id: "bot_a1", name: "Scout", job: "Stay watchful", instructions: "Stay watchful", jobInMemory: true,
    look: { color: "mint", shape: "round", face: "happy" }, folder, sessionID: botSession, created: date,
  }]);
  json("groups.json", [{
    id: "grp_team", name: "Release", purpose: "Plan each week’s release", members: ["bot_a1"],
    seats: {}, heard: { bot_a1: "gm_2" }, created: date, viewed: date,
  }]);
  json("groups/grp_team.json", [
    { id: "gm_1", text: "What’s left?", time: date, kind: "message" },
    { id: "gm_2", author: "bot_a1", text: "Only the notes.", time: "2026-10-01T10:01:00Z", kind: "message" },
  ]);
  json("personalities.json", [{ id: "custom.keep", name: "Keep", description: "Be precise.", symbol: "star" }]);
  json("agent-messages.json", [{
    from: "ses_e1f290557ffeEzeWbOYhplyf1n", name: "git edit", to: "ses_far", machine: "fixture-machine", text: "Is the build green?",
  }]);
  const data = value => `<data>${Buffer.from(JSON.stringify(value)).toString("base64")}</data>`;
  write(before.preferences, `<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>
    <key>projectFolders</key><array><string>${before.repository}</string></array>
    <key>projectSettings</key>${data({ [before.repository]: { name: "Shop", folders: [], run: "make dev" } })}
    <key>git.branchPrefix</key><string>carried/</string>
    <key>toolApproval</key><string>askFirst</string>
    ${machines.length ? `<key>machines</key>${data(machines)}` : ""}
    <key>favoriteModels</key><string>anthropic/claude-opus-4-8</string>
  </dict></plist>`);
  assert.equal(spawnSync("/usr/bin/plutil", ["-convert", "binary1", before.preferences]).status, 0);
}

/** Everything in a folder, to compare it later: each entry's kind, mode and content, or that it can't be
 * read. `leave`: names in the folder itself that aren't compared. */
export function everything(folder, leave = () => false) {
  const seen = {}, read = get => { try { return get(); } catch (error) { if (error.code !== "EACCES") throw error; return "unreadable"; } };
  const walk = at => {
    const names = read(() => fs.readdirSync(path.join(folder, at)).sort());
    if (names === "unreadable") { seen[at + "/"] = names; return; }
    for (const each of names) {
      if (!at && leave(each)) continue;
      const name = path.join(at, each), file = path.join(folder, name), entry = fs.lstatSync(file), mode = (entry.mode & 0o777).toString(8);
      seen[name] = entry.isSymbolicLink() ? `link ${fs.readlinkSync(file)}`
        : entry.isDirectory() ? `folder ${mode}` : entry.isFile() ? `file ${mode} ${read(() => digest(fs.readFileSync(file)))}` : "other";
      if (entry.isDirectory()) walk(name);
    }
  };
  walk("");
  return seen;
}
