// The installed app itself, updated with its computer's Kuvo on Windows and Linux: built apps that open
// their window, tell their box so, and restart when a person presses Restart. Everything but that is as in
// app-updates.test.mjs, in a folder of the test's own.
//
// It needs a screen, whose keyboard and pointer it uses: a signed-in desktop on Windows, an X server on
// Linux (Xvfb with a window manager, xdotool and xclip).
// KUVO_CONFORMANCE_APPS holds a folder for each version (0.8.0-beta.61: today's release, or main; .62 and
// .63: the same build twice), with the files of its pack. KUVO_CONFORMANCE_SHOTS is where pictures of the
// window go.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";

import { boxBinary, readJSON, request, until, write } from "./adapter.mjs";
import { seedSession } from "./claude.mjs";
import { appFiles, computer, program, settled, tar, windows } from "./installed-app.mjs";

const [released, first, second, broken, newest] = [61, 62, 63, 64, 65].map(beta => `0.8.0-beta.${beta}`);
const skip = process.env.KUVO_CONFORMANCE_APPS ? false : "Supply built apps in KUVO_CONFORMANCE_APPS.";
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

/** Where Restart is in Settings › Updates, in a window of the size it first opens with. */
const RESTART = [1088, 196];

/** Closes the window of process `pid`, as a person does. */
function closes(pid) {
  if (windows) powershell("if (!(Get-Process -Id $env:ITS_PID).CloseMainWindow()) { throw 'Its window does not close.' }", { ITS_PID: String(pid) });
  else execFileSync("xdotool", ["search", "--onlyvisible", "--pid", String(pid), "windowquit"]);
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
  const pc = await computer(t, { version: released, ...options, env: { KUVO_TEST_APP_PROVES: "", KUVO_TEST_APP_RETRIES: "", KUVO_TEST_APP_SETTLES: "" } });
  // A conversation that's open behind that page. (Noted before each opening by hand: an app that opens while
  // its computer's Kuvo is still reading its conversations forgets it.)
  seedSession(pc.home, conversation);
  const settings = path.join(pc.home, "desktop/settings.json");
  const placed = () => write(settings, JSON.stringify({ welcomed: true, quitNoteSeen: true, place: { computers: { nearest: { area: "settings", session: conversation, settings: "yours/updates", picked: { settings: "yours/updates" } } } } }));
  // What says to the app that its computer's Kuvo is set up here. (Nothing runs it: the test started the box.)
  for (const [name, bytes] of windows ? [["kuvo-box.exe", fs.readFileSync(boxBinary().file)]] : [["kuvo-start", "#!/bin/sh\nexit 1\n"]]) write(path.join(pc.home, "bin", name), bytes, { mode: 0o700 });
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

test("from an app that can't restart itself to one that does, one that doesn't open, and the next", { skip, timeout: 30 * 60_000 }, async t => {
  const pc = await withApps(t, process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN ? { binary: boxBinary(process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN) } : {});
  const mark = what => t.diagnostic(`${new Date().toISOString()} ${what}`);
  // (Where this account has a Kuvo of its own, its entry in Installed apps is left alone.)
  const entry = "HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\run.kuvo.code";
  if (windows) {
    assert.equal(powershell(`Test-Path '${entry}'`).trim(), "False", "this account has a Kuvo installed");
    t.after(() => powershell(`Remove-Item '${entry}' -Recurse -ErrorAction SilentlyContinue`));
    powershell(`New-Item '${entry}' -Force | Out-Null; Set-ItemProperty '${entry}' InstallLocation $env:ITS_FOLDER; Set-ItemProperty '${entry}' DisplayVersion '${released}'`, { ITS_FOLDER: pc.app.folder });
  }
  pc.launch();
  const old = await pc.opens(released);
  mark(`${released} is open`);
  pc.offer(first);
  pc.look();
  let box = await pc.on(first);
  mark(`this computer's Kuvo is ${first}`);
  await pc.becomes(first);
  mark(`the app opens as ${first} from now on`);
  await pause(5000);
  assert.equal(pc.windowsOf(released).length, 1, "the one that's open goes on");
  closes(old.pid);
  await until(() => !pc.windowsOf(released).length, "it's closed");
  pc.launch();
  let one = await pc.opens(first);
  // (Nobody but the app itself says so here: its window is drawn.)
  await settled(pc, `${first} says that it's open`);
  mark(`${first} opened and stays`);
  await until(() => pc.app.versions().length === 1, () => `one version: ${pc.app.versions()}`, 120000);
  await pause(4000);
  pc.shot(one, "1-looked");
  const before = look(one.pid);
  // A line that isn't sent, in the conversation; and back to the page.
  const line = "half a thought that is not sent";
  const written = () => act(one.pid, { keys: ["^2", "^a", "^c"], copies: true });
  act(one.pid, { keys: ["^2", line] });
  assert.equal(written(), line, "it's in the composer");
  act(one.pid, { keys: ["^5"] });
  assert.equal(pc.conversation(), conversation);

  pc.offer(second);
  pc.look();
  box = await pc.on(second);
  await pc.becomes(second);
  mark(`the app opens as ${second} from now on`);
  const waits = await until(async () => (await pc.app_(box))?.waiting, "a version waits for the app to restart");
  assert.equal(waits.version, second);
  await pause(2000);
  pc.shot(one, "2-ready");
  // Restart is pressed: it comes back as the new version, where it was, in the same conversation with that line.
  act(one.pid, { at: RESTART });
  one = await pc.opens(second);
  mark(`it restarted into ${second}`);
  await settled(pc, `${second} says that it's open`);
  if (windows) assert.equal(powershell(`(Get-ItemProperty '${entry}').DisplayVersion`).trim(), second, "Installed apps says its version");
  const after = look(one.pid);
  mark(`its window: ${JSON.stringify(before)}, then ${JSON.stringify(after)}`);
  for (const side of ["x", "y", "width", "height"]) assert.ok(Math.abs(before[side] - after[side]) <= 2, `its window is where it was: ${JSON.stringify([before, after])}`);
  assert.equal(fs.existsSync(path.join(pc.home, "desktop/reopen.json")), false);
  await until(() => running(pc.app.folder).length === 1, () => `what brought it back is gone: ${JSON.stringify(running(pc.app.folder))}`, 60000);
  assert.equal(written(), line, "the line is still there");
  assert.equal(pc.conversation(), conversation);
  act(one.pid, { keys: ["^5"] });
  mark("the line that wasn't sent is there, in the same conversation");
  await until(() => pc.app.versions().length === 1, () => `one version: ${pc.app.versions()}`, 180000);

  // One that answers for its version and then doesn't open: the app comes back as the one before.
  pc.offer(broken, { opens: "crashes" });
  pc.look();
  box = await pc.on(broken);
  await pc.becomes(broken);
  mark(`the app opens as ${broken} from now on, which crashes`);
  await until(async () => (await pc.app_(box))?.waiting, "a version waits for the app to restart");
  await pause(2000);
  act(one.pid, { at: RESTART });
  await pc.becomes(second, "again, once it crashed twice");
  one = await pc.opens(second);
  mark(`it's ${second} again`);
  const said = await until(async () => (await pc.app_(box))?.said, "why is said");
  assert.match(said, new RegExp(`^Kuvo ${broken.replaceAll(".", "\\.")} didn’t open on this (PC|computer)`));
  await pause(5000);
  pc.shot(one, "3-back");
  assert.equal((await request(box, "GET", "kuvo/update")).json.version, broken, "this computer's Kuvo stays");
  await until(() => running(pc.app.folder).length === 1, () => `one app, and no helper: ${JSON.stringify(running(pc.app.folder))}`, 60000);
  assert.equal(written(), line, "the line is there in the version before too");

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
  const missing = await until(async () => { const { said } = await pc.app_(box) ?? {}; return said?.includes("libxkbcommom") && said; }, () => `what it lacks should be said\n${pc.log()}`, 120000);
  mark(missing);
  assert.equal(pc.app.current(), `v_${second}`);
  assert.equal(pc.windowsOf(second).length, 1, "the app goes on");
  process.kill(one.pid);
  await until(() => !pc.windowsOf(second).length, "it's closed");
  pc.launch();
  one = await pc.opens(second);
  await pause(5000);
  pc.shot(one, "4-lacks");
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
