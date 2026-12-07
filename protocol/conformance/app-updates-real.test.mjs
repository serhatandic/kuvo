// The installed app itself, updated with its computer's Kuvo on Windows and Linux: built apps that open
// their window, tell their box so, and restart by themselves. Everything but that is as in
// app-updates.test.mjs, in a folder of the test's own.
//
// It needs a screen: a signed-in desktop on Windows, an X server on Linux (Xvfb with a window manager).
// KUVO_CONFORMANCE_APPS holds a folder for each version (0.8.0-beta.61: today's release, or main; .62 and
// .63: the same build twice), with the files of its pack. KUVO_CONFORMANCE_SHOTS is where pictures of the
// window go.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";

import { boxBinary, request, until, write } from "./adapter.mjs";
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
  [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr w);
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
ConvertTo-Json -Compress @{ x = $r.L; y = $r.T; width = $r.Rr - $r.L; height = $r.B - $r.T; front = ([W]::GetForegroundWindow() -eq $w); maximized = [W]::IsZoomed($w) }`, { ITS_PID: String(pid), ITS_FILE: file ?? "" }));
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
  write(path.join(pc.home, "desktop/settings.json"), JSON.stringify({ welcomed: true, quitNoteSeen: true, place: { computers: { nearest: { area: "settings", settings: "yours/updates", picked: { settings: "yours/updates" } } } } }));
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
    /** Opens it as its menu entry does. */
    launch() {
      const output = fs.openSync(said, "a");
      spawn(path.join(pc.app.folder, windows ? "Kuvo.exe" : "kuvo"), [], { env, cwd: user, detached: true, stdio: ["ignore", output, output] }).unref();
      fs.closeSync(output);
    },
    shot(one, name) { if (shots) { fs.mkdirSync(shots, { recursive: true }); look(one.pid, path.join(shots, `${windows ? "windows" : "linux"}-${name}.png`)); } } };
}

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));

test("from an app that can't restart itself to one that does, one that doesn't open, and the next", { skip, timeout: 30 * 60_000 }, async t => {
  const pc = await withApps(t, process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN ? { binary: boxBinary(process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN) } : {});
  const mark = what => t.diagnostic(`${new Date().toISOString()} ${what}`);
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
  process.kill(old.pid);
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

  pc.offer(second);
  pc.look();
  box = await pc.on(second);
  await pc.becomes(second);
  mark(`the app opens as ${second} from now on`);
  const waits = await until(async () => (await pc.app_(box))?.waiting, "a version waits for the app to restart");
  assert.equal(waits.version, second);
  await pause(2000);
  pc.shot(one, "2-ready");
  // Nobody uses it: it restarts by itself, where it was.
  one = await pc.opens(second);
  mark(`it restarted into ${second}`);
  await settled(pc, `${second} says that it's open`);
  const after = look(one.pid);
  mark(`its window: ${JSON.stringify(before)}, then ${JSON.stringify(after)}`);
  for (const side of ["x", "y", "width", "height"]) assert.ok(Math.abs(before[side] - after[side]) <= 2, `its window is where it was: ${JSON.stringify([before, after])}`);
  assert.equal(fs.existsSync(path.join(pc.home, "desktop/reopen.json")), false);
  await until(() => running(pc.app.folder).length === 1, () => `what brought it back is gone: ${JSON.stringify(running(pc.app.folder))}`, 60000);
  await until(() => pc.app.versions().length === 1, () => `one version: ${pc.app.versions()}`, 180000);

  // One that answers for its version and then doesn't open: the app comes back as the one before.
  pc.offer(broken, { opens: "crashes" });
  pc.look();
  box = await pc.on(broken);
  await pc.becomes(broken);
  mark(`the app opens as ${broken} from now on, which crashes`);
  await pc.becomes(second, "again, once it crashed twice");
  one = await pc.opens(second);
  mark(`it's ${second} again`);
  const said = await until(async () => (await pc.app_(box))?.said, "why is said");
  assert.match(said, new RegExp(`^Kuvo ${broken.replaceAll(".", "\\.")} didn’t open on this (PC|computer)`));
  await pause(5000);
  pc.shot(one, "3-back");
  assert.equal((await request(box, "GET", "kuvo/update")).json.version, broken, "this computer's Kuvo stays");
  await until(() => running(pc.app.folder).length === 1, () => `one app, and no helper: ${JSON.stringify(running(pc.app.folder))}`, 60000);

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

/** A window of the test's own in front of everything, which notes every tenth of a second whose window is
 *  in front and which of the two is above; Kuvo's, process `pid`, is maximized first. */
async function inFront(t, pid, folder) {
  const noted = path.join(folder, "front.log"), ready = path.join(folder, "front.ready");
  const child = spawn("powershell.exe", ["-NoProfile", "-STA", "-Command", `
Add-Type -AssemblyName System.Windows.Forms
Add-Type @'
using System; using System.Text; using System.Runtime.InteropServices;
public static class F {
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr w);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr w, int how);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr w, out uint id);
  [DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
  [DllImport("user32.dll")] public static extern IntPtr GetWindow(IntPtr w, uint which);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr w);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr w, StringBuilder text, int most);
  public static uint Of(IntPtr w) { uint id; GetWindowThreadProcessId(w, out id); return id; }
  // The process whose visible window called Kuvo is above this one; 0 for none.
  public static uint Covered(IntPtr own) {
    for (var w = GetWindow(own, 3); w != IntPtr.Zero; w = GetWindow(w, 3)) {
      var text = new StringBuilder(64); GetWindowText(w, text, 64);
      if (IsWindowVisible(w) && text.ToString() == "Kuvo") return Of(w);
    }
    return 0;
  }
}
'@
[F]::ShowWindow((Get-Process -Id ${pid}).MainWindowHandle, 3) | Out-Null
Start-Sleep 2
$form = New-Object Windows.Forms.Form -Property @{ Text = 'In front'; Width = 900; Height = 600; StartPosition = 'CenterScreen' }
$timer = New-Object Windows.Forms.Timer -Property @{ Interval = 100 }
$script:began = $false
$timer.Add_Tick({
  if (!$script:began) {
    # (A key press, so Windows lets this one come to the front.)
    [F]::keybd_event(0x12, 0, 0, [UIntPtr]::Zero); [F]::SetForegroundWindow($form.Handle) | Out-Null; [F]::keybd_event(0x12, 0, 2, [UIntPtr]::Zero)
    if ([F]::GetForegroundWindow() -eq $form.Handle) { $script:began = $true; Set-Content -LiteralPath $env:ITS_READY 'ready' }
    return
  }
  $front = [F]::GetForegroundWindow()
  $covered = [F]::Covered($form.Handle)
  if ($front -ne $form.Handle -or $covered) { Add-Content -LiteralPath $env:ITS_LOG "$(Get-Date -Format o) in front: $(if ($front -eq $form.Handle) { 'the test' } else { "process $([F]::Of($front))" }), covered by $covered" }
})
$timer.Start()
[Windows.Forms.Application]::Run($form)`], { env: { ...process.env, ITS_LOG: noted, ITS_READY: ready }, stdio: ["ignore", "ignore", "inherit"] });
  t.after(() => child.kill());
  await until(() => fs.existsSync(ready), "the test's window comes to the front", 30000, 200);
  return { pid: child.pid, taken: () => fs.existsSync(noted) ? fs.readFileSync(noted, "utf8").trim() : "", close: () => child.kill() };
}

test("behind another window it restarts at once, stays behind, and fills the screen again once somebody comes to it; Installed apps says its version", { skip: skip || (windows ? false : "Linux: the desktop decides, so it waits."), timeout: 15 * 60_000 }, async t => {
  const pc = await withApps(t, { version: first });
  // (Where this account has a Kuvo of its own, its entry is left alone.)
  const entry = "HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\run.kuvo.code";
  assert.equal(powershell(`Test-Path '${entry}'`).trim(), "False", "this account has a Kuvo installed");
  t.after(() => powershell(`Remove-Item '${entry}' -Recurse -ErrorAction SilentlyContinue`));
  powershell(`New-Item '${entry}' -Force | Out-Null; Set-ItemProperty '${entry}' InstallLocation $env:ITS_FOLDER; Set-ItemProperty '${entry}' DisplayVersion '${first}'`, { ITS_FOLDER: pc.app.folder });
  pc.launch();
  let one = await pc.opens(first);
  let box = await pc.on(first);
  await until(async () => pc.app.journal().open?.version === first, () => pc.log(), 30000);
  const front = await inFront(t, one.pid, path.dirname(pc.home));
  assert.deepEqual([look(one.pid).maximized, look(one.pid).front], [true, false]);
  pc.offer(second);
  pc.look();
  box = await pc.on(second);
  await pc.becomes(second);
  const switched = Date.now();
  t.diagnostic(`${new Date().toISOString()} switched; process ${one.pid} is ${first}`);
  one = await pc.opens(second);
  t.diagnostic(`${new Date().toISOString()} process ${one.pid} is ${second}`);
  t.diagnostic(`it restarted ${Math.round((Date.now() - switched) / 1000)} s after the switch`);
  await settled(pc, `${second} says that it's open`);
  await pause(3000);
  assert.equal(front.taken(), "", "the window in front stays there, and nothing covers it");
  assert.equal(look(one.pid).front, false);
  assert.equal(powershell(`(Get-ItemProperty '${entry}').DisplayVersion`).trim(), second);
  assert.ok(box);
  // Somebody comes to it.
  front.close();
  pc.launch();
  await until(() => { const at = look(one.pid); return at?.front && at.maximized; }, () => `it fills the screen again: ${JSON.stringify(look(one.pid))}`, 30000, 500);
});
