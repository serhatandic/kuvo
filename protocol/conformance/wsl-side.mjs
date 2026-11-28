// The Windows side of WSL 2 for scenarios that run inside it: its sign-in tasks, through
// PowerShell as the box reaches them.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import path from "node:path";

const digest = text => createHash("sha256").update(text).digest("hex");

export const onWsl = process.platform === "linux" && !!process.env.WSL_DISTRO_NAME;

// What a WSL session has, as a scenario's isolated environment doesn't: its distribution and
// interop, and the switch that lets a scratch home register its own (disposable) Windows task.
export const wslSession = () => onWsl ? {
  ...Object.fromEntries(["WSL_DISTRO_NAME", "WSL_INTEROP"].filter(name => process.env[name]).map(name => [name, process.env[name]])),
  KUVO_TEST_WSL_TASK: "1",
} : {};

// The Windows side of WSL 2, through PowerShell as the box reaches it.
export function windowsSide(distro, home) {
  const ps = execFileSync("/usr/bin/wslpath", ["-u", "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"], { encoding: "utf8" }).trim();
  const literal = text => "'" + text.replaceAll("'", "''") + "'";
  const encode = text => Buffer.from(text, "utf16le").toString("base64");
  const flags = "-NoLogo -NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand";
  const windows = script => execFileSync(ps, [...flags.split(" "), encode("$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue';\n" + script)],
    { encoding: "utf8", timeout: 15000, stdio: ["ignore", "pipe", "pipe"] }).trim();
  const user = windows("[Security.Principal.WindowsIdentity]::GetCurrent().User.Value");
  const task = "KuvoCode-WSL-" + digest(JSON.stringify([user, distro, home])).slice(0, 32);
  const action = keeper => flags + " " + encode(`& "$env:SystemRoot\\System32\\wsl.exe" -d ${literal(distro)} --cd ~ --exec /usr/bin/setsid --wait /usr/bin/env ${literal("HOME=" + path.dirname(home))} /bin/sh ${literal(path.join(home, "bin", keeper))} wsl-keep\nexit $LASTEXITCODE`);
  const name = literal(task);
  const details = () => JSON.parse(windows(`$task=Get-ScheduledTask -TaskName ${name} -ErrorAction SilentlyContinue
if (!$task) { 'null' } else { [pscustomobject]@{action=$task.Actions[0].Arguments;user=$task.Principal.UserId;trigger=$task.Triggers[0].UserId;hidden=$task.Settings.Hidden} | ConvertTo-Json -Compress }`));
  const remove = () => windows(`$task=Get-ScheduledTask -TaskName ${name} -ErrorAction SilentlyContinue
if ($task) { $task | Unregister-ScheduledTask -Confirm:$false }
exit 0`);
  return { windows, user, task, name, literal, action, details, remove };
}
