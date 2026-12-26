// The installed app itself, updated on Windows and Linux with its computer's updater and its Kuvo: built apps
// that open their window, say so, and restart when a person presses Restart to Update. Everything but that is as
// in app-updates.test.mjs and updater-itself.test.mjs, in a folder of the test's own. On Windows the updater is
// run by the starter; the tasks themselves are the test's.
//
// It needs a screen, whose keyboard and pointer it uses: a signed-in desktop on Windows, an X server on
// Linux (Xvfb with a window manager, xdotool and xclip).
// KUVO_CONFORMANCE_APPS holds a folder for each version (0.8.0-beta.61: today's release, or main; .62 and
// .63: the same build twice), with the files of its pack. KUVO_CONFORMANCE_PREVIOUS_BOX_BIN is .61's box, with
// its starter beside it. KUVO_CONFORMANCE_SHOTS is where pictures of the
// window go.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";

import { boxBinary, readJSON, request, until, write } from "./adapter.mjs";
import { seedSession } from "./claude.mjs";
import { digest } from "./install-media.mjs";
import { appFiles, computer, exe, program, settled, tar, updaterFiles, windows } from "./installed-app.mjs";

const [released, first, second, badUpdater, badBox, badApp, newest] = [61, 62, 63, 64, 65, 66, 67].map(beta => `0.8.0-beta.${beta}`);
const skip = !windows && process.platform !== "linux"
  ? "These installed apps use the Linux or Windows updater. The Mac has its own app-updates-mac scenarios."
  : !process.env.KUVO_CONFORMANCE_APPS && "Supply built apps in KUVO_CONFORMANCE_APPS.";
const powershell = (script, env = {}) => execFileSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", script], { encoding: "utf8", env: { ...process.env, ...env } });

/** The app's processes: [{ pid, version, helper }]. */
function running(folder) {
  const found = [];
  const add = (pid, file, line) => {
    const version = /[\\/]versions[\\/]v_([^\\/]+)[\\/]kuvo(?:\.exe)?$/i.exec(file)?.[1];
    if (version && file.toLowerCase().startsWith(folder.toLowerCase())) found.push({ pid, version, helper: line.includes("--bring-back") });
  };
  if (windows) {
    const said = powershell("ConvertTo-Json -Compress @(Get-CimInstance Win32_Process -Filter \"Name='kuvo.exe'\" | Select-Object ProcessId,ExecutablePath,CommandLine)").trim();
    for (const one of said ? [JSON.parse(said)].flat() : []) add(one.ProcessId, one.ExecutablePath ?? "", one.CommandLine ?? "");
  } else {
    for (const pid of fs.readdirSync("/proc").filter(name => /^\d+$/.test(name))) {
      try { add(Number(pid), fs.readlinkSync(`/proc/${pid}/exe`), fs.readFileSync(`/proc/${pid}/cmdline`, "utf8")); } catch {}
    }
  }
  return found;
}

/** The window of process `pid`: where it is and whether it's in front; and a picture of it in `file`. */
function look(pid, file) {
  if (windows) {
    return JSON.parse(powershell(`
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class W {
  [StructLayout(LayoutKind.Sequential)] public struct R { public int L, T, Rr, B; }
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr w, out R r);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr w, IntPtr d, uint f);
}
'@
[W]::SetProcessDPIAware() | Out-Null
$w = (Get-Process -Id $env:ITS_PID).MainWindowHandle
if ($w -eq [IntPtr]::Zero) { 'null'; exit }
$r = New-Object W+R
[W]::GetWindowRect($w, [ref]$r) | Out-Null
if ($env:ITS_FILE) {
  $b = New-Object Drawing.Bitmap ($r.Rr - $r.L), ($r.B - $r.T)
  $g = [Drawing.Graphics]::FromImage($b); $d = $g.GetHdc()
  [W]::PrintWindow($w, $d, 2) | Out-Null
  $g.ReleaseHdc($d); $g.Dispose(); $b.Save($env:ITS_FILE)
}
ConvertTo-Json -Compress @{ x = $r.L; y = $r.T; width = $r.Rr - $r.L; height = $r.B - $r.T; front = ([W]::GetForegroundWindow() -eq $w) }`, { ITS_PID: String(pid), ITS_FILE: file ?? "" }));
  }
  const x = (command, ...args) => { try { return execFileSync(command, args, { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }); } catch { return ""; } };
  for (const id of new Set(x("xwininfo", "-root", "-tree").match(/0x[0-9a-f]+/g) ?? [])) {
    if (!new RegExp(`= ${pid}$`, "m").test(x("xprop", "-id", id, "_NET_WM_PID"))) continue;
    const info = x("xwininfo", "-id", id), at = name => Number(new RegExp(`${name}: +(-?\\d+)`).exec(info)?.[1]);
    if (!info.includes("IsViewable") || at("Width") < 300) continue;
    if (file) x("import", "-window", id, file);
    const active = /0x[0-9a-f]+/.exec(x("xprop", "-root", "_NET_ACTIVE_WINDOW"))?.[0];
    return { x: at("Absolute upper-left X"), y: at("Absolute upper-left Y"), width: at("Width"), height: at("Height"), front: Number(active) === Number(id) };
  }
  return null;
}

/** What a person does at the window of process `pid`, which comes to the front for it: `keys` ("^2" is Ctrl+2)
 *  or words, then a click at `at` (from its top left); with `copies`, what that left on the clipboard. */
function act(pid, { keys = [], at, copies = false }) {
  if (windows) {
    return powershell(`
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class I {
  [StructLayout(LayoutKind.Sequential)] public struct P { public int X, Y; }
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr w, IntPtr after, int x, int y, int cx, int cy, uint f);
  [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr w, ref P p);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, UIntPtr e);
}
'@
[I]::SetProcessDPIAware() | Out-Null
$w = (Get-Process -Id $env:ITS_PID).MainWindowHandle
function Click([int]$x, [int]$y) {
  $p = New-Object I+P; $p.X = $x; $p.Y = $y
  [I]::ClientToScreen($w, [ref]$p) | Out-Null
  [I]::SetCursorPos($p.X, $p.Y) | Out-Null; Start-Sleep -Milliseconds 300
  [I]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 50; [I]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
}
for ($n = 0; [I]::GetForegroundWindow() -ne $w; $n++) {
  if ($n -gt 5) { throw 'It does not come to the front.' }
  # (Over the others, then no longer kept there; and a click in its title bar.)
  foreach ($after in -1, -2) { [I]::SetWindowPos($w, [IntPtr]$after, 0, 0, 0, 0, 0x13) | Out-Null }
  Click 750 22
  Start-Sleep -Milliseconds 1200
}
$before = [Windows.Forms.Clipboard]::GetText()
if ($env:ITS_COPIES) { [Windows.Forms.Clipboard]::Clear() }
foreach ($keys in (ConvertFrom-Json $env:ITS_KEYS)) { [Windows.Forms.SendKeys]::SendWait($keys); Start-Sleep -Milliseconds 1000 }
if ($env:ITS_AT) { $x, $y = $env:ITS_AT -split ','; Click $x $y }
if ($env:ITS_COPIES) {
  [Console]::Out.Write([Windows.Forms.Clipboard]::GetText())
  if ($before) { [Windows.Forms.Clipboard]::SetText($before) } else { [Windows.Forms.Clipboard]::Clear() }
}`, { ITS_PID: String(pid), ITS_KEYS: JSON.stringify(keys), ITS_AT: at?.join(",") ?? "", ITS_COPIES: copies ? "1" : "" });
  }
  const x = (...args) => execFileSync("xdotool", args, { encoding: "utf8" }).trim();
  const id = x("search", "--onlyvisible", "--pid", String(pid)).split("\n").at(-1);
  x("windowactivate", "--sync", id);
  for (const one of keys) {
    if (one.startsWith("^")) x("key", `ctrl+${one.slice(1)}`); else x("type", "--delay", "30", one);
    x("sleep", "1");
  }
  if (at) x("mousemove", "--window", id, String(at[0]), String(at[1]), "sleep", "0.3", "click", "1");
  return copies ? execFileSync("xclip", ["-selection", "clipboard", "-o"], { encoding: "utf8" }) : "";
}

/** Where Restart to Update is, in a window of the size it first opens with; and Restart in Settings › Updates,
 *  which is all the app of .61 has. */
const UPDATE = process.env.KUVO_CONFORMANCE_UPDATE_AT?.split(",").map(Number) ?? (windows ? [940, 22] : [1070, 22]);
const RESTART = [1088, 196];

/** Closes the window of process `pid`, as a person does. */
function closes(pid) {
  if (windows) powershell("if (!(Get-Process -Id $env:ITS_PID).CloseMainWindow()) { throw 'Its window does not close.' }", { ITS_PID: String(pid) });
  else {
    const id = execFileSync("xdotool", ["search", "--onlyvisible", "--pid", String(pid)], { encoding: "utf8" }).trim().split("\n").at(-1);
    execFileSync("xdotool", ["windowactivate", "--sync", id, "key", "alt+F4"]);
  }
}

/** A computer with built apps, whose app shows Settings › Updates as it opens. */
async function withApps(t, options) {
  // (Before what takes the folder away.)
  const shots = process.env.KUVO_CONFORMANCE_SHOTS;
  let folder;
  t.after(async () => {
    for (const one of folder && shots && !t.passed ? running(folder) : []) look(one.pid, path.join(shots, `failed-${one.version}-${one.pid}.png`));
    for (const one of folder ? running(folder) : []) { try { process.kill(one.pid, "SIGKILL"); } catch {} }
    if (folder) await until(() => !running(folder).length, "the apps are gone", 15000, 500);
  });
  // (The real times: two minutes to open, a minute between tries.)
  const pc = await computer(t, { version: released, starts: windows, rescues: !windows, ...options, env: { KUVO_TEST_APP_PROVES: "", KUVO_TEST_APP_RETRIES: "", KUVO_TEST_APP_SETTLES: "" } });
  // A conversation that's open behind that page. (Noted before each opening by hand: an app that opens while
  // its computer's Kuvo is still reading its conversations forgets it.)
  seedSession(pc.home, conversation);
  const settings = path.join(pc.home, "desktop/settings.json");
  const placed = () => write(settings, JSON.stringify({ welcomed: true, quitNoteSeen: true, place: { computers: { nearest: { area: "settings", session: conversation, settings: "yours/updates", picked: { settings: "yours/updates" } } } } }));
  // What says to the app that its computer's Kuvo is set up here. (On Windows that's the updater in `bin`. Nothing
  // runs this one: the test started the box.)
  if (!windows) write(path.join(pc.home, "bin/kuvo-start"), "#!/bin/sh\nexit 1\n", { mode: 0o700 });
  write(path.join(pc.home, "box/kind"), "machine\n");
  const user = path.dirname(pc.home);
  const env = { ...Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith("KUVO_"))), HOME: user, USERPROFILE: user, XDG_CONFIG_HOME: "", XDG_DATA_HOME: "", XDG_CACHE_HOME: "", XDG_STATE_HOME: "" };
  for (const [name, value] of Object.entries(env)) if (value === "") delete env[name];
  // (The release its version carries is signed with the test's key.)
  env.KUVO_TEST_RELEASE_KEY = pc.env.KUVO_TEST_RELEASE_KEY;
  const windowsOf = version => running(pc.app.folder).filter(one => !one.helper && one.version === version);
  const opens = async version => {
    const one = await until(() => { const [one] = windowsOf(version); return one && look(one.pid) && one; }, () => `a window of ${version} should be open: ${JSON.stringify(running(pc.app.folder))}\n${pc.log()}`, 90000, 500);
    return one;
  };
  folder = pc.app.folder;
  // (What the app itself says, for a run that fails.)
  const said = path.join(user, "app.log");
  const log = () => `${pc.log()}\n${JSON.stringify(running(pc.app.folder))}\n${fs.existsSync(said) ? fs.readFileSync(said, "utf8").slice(-4000) : ""}\n${fs.existsSync(path.join(pc.app.folder, "openings")) ? fs.readFileSync(path.join(pc.app.folder, "openings"), "utf8") : ""}`;
  return { ...pc, log, opens, windowsOf,
    /** The conversation the app has open. */
    conversation: () => readJSON(settings).place?.computers?.nearest?.session,
    /** Opens it as its menu entry does. */
    launch() {
      placed();
      const output = fs.openSync(said, "a");
      spawn(path.join(pc.app.folder, windows ? "Kuvo.exe" : "kuvo"), [], { env, cwd: user, detached: true, stdio: ["ignore", output, output] }).unref();
      fs.closeSync(output);
    },
    shot(one, name) { if (shots) { fs.mkdirSync(shots, { recursive: true }); look(one.pid, path.join(shots, `${windows ? "windows" : "linux"}-${name}.png`)); } } };
}

const conversation = "ses_real_app";
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));

/** The updater in charge is `version`'s, and stays. */
const updates = (pc, version) => until(() => {
  const [file] = windows ? (() => { try { const { current, trial } = readJSON(path.join(pc.home, "updater/state.json")); return [!trial && path.join(pc.home, "updater", current, "kuvo-keeper.exe")]; } catch { return []; } })() : [path.join(pc.home, "rescue/kuvo-box")];
  return file && fs.existsSync(file) && digest(fs.readFileSync(file)) === digest(updaterFiles(version, "works")[`bin/kuvo-keeper${exe}`]) && pc.updater();
}, () => `the updater should be ${version}'s\n${pc.log()}`, 180000, 500);

test("the updater, the box and the app are all new; each of them that's broken goes back alone; and the line is there each time", { skip, timeout: 35 * 60_000 }, async t => {
  const pc = await withApps(t, process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN ? { binary: boxBinary(process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN) } : {});
  const mark = what => t.diagnostic(`${new Date().toISOString()} ${what}`);
  // (Where this account has a Kuvo of its own, its entry in Installed apps is left alone.)
  const entry = "HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\run.kuvo.code";
  if (windows) {
    assert.equal(powershell(`Test-Path '${entry}'`).trim(), "False", "this account has a Kuvo installed");
    t.after(() => powershell(`Remove-Item '${entry}' -Recurse -ErrorAction SilentlyContinue`));
    powershell(`New-Item '${entry}' -Force | Out-Null; Set-ItemProperty '${entry}' InstallLocation $env:ITS_FOLDER; Set-ItemProperty '${entry}' DisplayVersion '${released}'`, { ITS_FOLDER: pc.app.folder });
  }
  const line = "half a thought that is not sent";
  let one, box;
  const written = () => act(one.pid, { keys: ["^2", "^a", "^c"], copies: true });
  const waits = async () => {
    await until(async () => (await pc.app_(box))?.waiting, () => `a version waits for the app to restart\n${pc.log()}`, 60000);
    await pause(4000);
  };

  // From the release before: its app has Restart in Settings › Updates.
  pc.launch();
  one = await pc.opens(released);
  await until(() => pc.app.journal().open?.version === released, () => pc.log(), 60000);
  await pause(4000);
  act(one.pid, { keys: ["^2", line] });
  assert.equal(written(), line, "it's in the composer");
  act(one.pid, { keys: ["^5"] });
  mark(`${released} is open, with a line that isn't sent`);
  pc.offer(first, { updater: "works" });
  pc.look();
  box = await pc.on(first);
  await updates(pc, first);
  await pc.becomes(first);
  mark(`the updater and Kuvo are ${first}'s, and the app opens as ${first} from now on`);
  await waits();
  assert.equal(pc.windowsOf(released).length, 1, "the one that's open goes on");
  act(one.pid, { at: RESTART });
  one = await pc.opens(first);
  await settled(pc, `${first} says that it's open`);
  assert.equal(written(), line, "the line came along");
  act(one.pid, { keys: ["^5"] });
  mark(`it's ${first}, with that line`);
  await until(() => pc.app.versions().length === 1, () => `one version: ${pc.app.versions()}`, 180000);
  const before = look(one.pid);

  // The next one, through the title bar's button.
  pc.offer(second, { updater: "works" });
  pc.look();
  box = await pc.on(second);
  await updates(pc, second);
  await pc.becomes(second);
  await waits();
  pc.shot(one, "1-restart-to-update");
  act(one.pid, { at: UPDATE });
  one = await pc.opens(second);
  await settled(pc, `${second} says that it's open`);
  if (windows) assert.equal(powershell(`(Get-ItemProperty '${entry}').DisplayVersion`).trim(), second, "Installed apps says its version");
  const after = look(one.pid);
  mark(`its window: ${JSON.stringify(before)}, then ${JSON.stringify(after)}`);
  for (const side of ["x", "y", "width", "height"]) assert.ok(Math.abs(before[side] - after[side]) <= 2, `its window is where it was: ${JSON.stringify([before, after])}`);
  await until(() => running(pc.app.folder).length === 1, () => `what brought it back is gone: ${JSON.stringify(running(pc.app.folder))}`, 60000);
  assert.equal(written(), line, "the line is still there");
  assert.equal(pc.conversation(), conversation);
  act(one.pid, { keys: ["^5"] });
  mark(`the button: it's ${second}, all three of them, in the same conversation with that line`);
  await until(() => pc.app.versions().length === 1, () => `one version: ${pc.app.versions()}`, 180000);

  // A broken updater: the one before goes on, and updates the rest.
  pc.offer(badUpdater, { updater: "crashes", apps: null });
  pc.look();
  box = await pc.on(badUpdater);
  const goesOn = await updates(pc, second);
  mark(`${badUpdater}: its updater crashes, ${second}'s goes on (${goesOn}), and Kuvo is ${badUpdater}`);
  assert.equal(pc.windowsOf(second)[0]?.pid, one.pid, "the app goes on");

  // A broken box: the one before answers again.
  pc.offer(badBox, { updater: "works", broken: true, apps: null });
  pc.look();
  await until(() => fs.existsSync(path.join(pc.run, "update.json")) && fs.readFileSync(path.join(pc.run, "update.json"), "utf8").includes(badBox), () => `it's tried\n${pc.log()}`, 120000, 100);
  await until(async () => { try { const now = readJSON(path.join(pc.run, "serve.json")); return now.pid !== box.pid && !fs.existsSync(path.join(pc.run, "previous")) && (await request(now, "GET", "kuvo/update")).json.version === badUpdater && (box = now); } catch { return false; } }, () => `${badUpdater} should answer again\n${pc.log()}`, 240000, 500);
  mark(`${badBox}: its Kuvo crashes, and ${badUpdater}'s answers again`);
  assert.equal(pc.windowsOf(second)[0]?.pid, one.pid, "the app goes on");

  // A broken app: it answers for its version and then doesn't open. The one before comes back, and says so.
  pc.offer(badApp, { updater: "works", opens: "crashes" });
  pc.look();
  box = await pc.on(badApp);
  await updates(pc, badApp);
  await pc.becomes(badApp);
  mark(`the app opens as ${badApp} from now on, which crashes`);
  await waits();
  act(one.pid, { at: UPDATE });
  await pc.becomes(second, "again, once it crashed twice");
  one = await pc.opens(second);
  const { back } = await until(async () => { const said = await pc.app_(box); return said?.back && said; }, "why is said");
  assert.deepEqual(back, { version: badApp, words: `Kuvo ${badApp} didn’t open, so you’re back on beta.63.` });
  await pause(6000);
  pc.shot(one, "2-went-back");
  assert.equal((await request(box, "GET", "kuvo/update")).json.version, badApp, "this computer's Kuvo stays");
  await until(() => running(pc.app.folder).length === 1, () => `one app, and no helper: ${JSON.stringify(running(pc.app.folder))}`, 60000);
  assert.equal(written(), line, "the line is there in the version before too");
  mark(`it's ${second} again, with that line; the updater and Kuvo are ${badApp}'s`);

  // Closed and opened again.
  closes(one.pid);
  await until(() => !running(pc.app.folder).length, "it's closed");
  pc.launch();
  one = await pc.opens(second);
  await pause(6000);
  assert.equal(written(), line, "the line is there after closing Kuvo");
  mark("closed and opened again, the line is there");

  if (windows) return;
  // Linux: one that needs a library this computer lacks is found out before the switch, and says which.
  const files = appFiles(second);
  const needs = Buffer.from("libxkbcommon.so.0\0"), lacks = Buffer.from("libxkbcommom.so.0\0");
  const at = files[program].indexOf(needs);
  assert.ok(at > 0, "the app names the library");
  lacks.copy(files[program], at);
  pc.offer(newest, { files, bytes: tar(files) });
  pc.look();
  box = await pc.on(newest);
  mark(await until(async () => { const { said } = await pc.app_(box) ?? {}; return said?.includes("libxkbcommom") && said; }, () => `what it lacks should be said\n${pc.log()}`, 120000));
  assert.equal(pc.app.current(), `v_${second}`);
  assert.equal(pc.windowsOf(second).length, 1, "the app goes on");
});

test("it never restarts by itself: closed and opened again, it's the new version", { skip, timeout: 10 * 60_000 }, async t => {
  const pc = await withApps(t, { version: first });
  pc.launch();
  const old = await pc.opens(first);
  await until(() => pc.app.journal().open?.version === first, () => pc.log(), 30000);
  pc.offer(second);
  pc.look();
  await pc.on(second);
  await pc.becomes(second);
  await pause(20_000);
  assert.deepEqual(running(pc.app.folder).map(one => [one.pid, one.version]), [[old.pid, first]], "the one that's open goes on");
  closes(old.pid);
  await until(() => !running(pc.app.folder).length, "it's closed");
  pc.launch();
  await pc.opens(second);
  await settled(pc, `${second} says that it's open`);
  assert.equal(pc.app.current(), `v_${second}`);
  await until(() => pc.app.versions().length === 1, () => `one version: ${pc.app.versions()}`, 120000);
  t.diagnostic(`closed and opened again, it's ${second}`);
});

test("an older app opens with what a newer one saved, and takes nothing of it away", { skip, timeout: 10 * 60_000 }, async t => {
  const pc = await withApps(t, { version: second });
  const line = "typed in the newer one";
  const opened = async version => {
    pc.launch();
    const one = await pc.opens(version);
    await until(() => pc.app.journal().open?.version === version, () => pc.log(), 60000);
    await pause(5000);
    return one;
  };
  const closed = async one => {
    closes(one.pid);
    await until(() => !running(pc.app.folder).length, "it's closed");
  };
  let one = await opened(second);
  act(one.pid, { keys: ["^2", line] });
  await pause(1500);
  await closed(one);
  // The same build under the version before, and the one from before there was a file for what's typed.
  for (const version of [first, released]) {
    pc.app.put(version);
    one = await opened(version);
    if (version === first) assert.equal(act(one.pid, { keys: ["^2", "^a", "^c"], copies: true }), line, "it has what the newer one kept");
    assert.equal(pc.conversation(), conversation);
    await closed(one);
  }
  pc.app.put(second);
  one = await opened(second);
  assert.equal(act(one.pid, { keys: ["^2", "^a", "^c"], copies: true }), line, "the older one left it alone");
  t.diagnostic(`${first} and ${released} open with what ${second} saved`);
});
