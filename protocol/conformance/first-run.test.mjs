// A first run on a fresh computer (`kuvo/setup/ready`): ready as soon as a model of yours runs,
// with OpenCode installed and never started for it (it's a coding agent that starts on first use).
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { boxBinary, readJSON, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const pinned = process.env.KUVO_CONFORMANCE_OPENCODE;
const pin = readJSON(new URL("../../box/resources/shared/engine-pin.json", import.meta.url));
const skip = (boxBinary().typescript && "The reference runs its engine for the first run.")
  || (!pinned && "Set KUVO_CONFORMANCE_OPENCODE to the pinned OpenCode.");

/** The processes under `pid`, itself included, as `ps` names them. */
function under(pid) {
  if (process.platform === "win32") {
    const rows = JSON.parse(execFileSync("powershell.exe", ["-NoProfile", "-Command",
      "Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,Name | ConvertTo-Json"], { encoding: "utf8" }));
    return walk(pid, rows.map(row => ({ pid: row.ProcessId, ppid: row.ParentProcessId, name: row.Name })));
  }
  const rows = execFileSync("ps", ["-axo", "pid=,ppid=,comm="], { encoding: "utf8" }).trim().split("\n")
    .map(line => line.trim().split(/\s+/)).map(([p, pp, ...name]) => ({ pid: +p, ppid: +pp, name: name.join(" ") }));
  return walk(pid, rows);
}
function walk(pid, rows) {
  const ours = new Set([pid]);
  for (let grew = true; grew;) {
    grew = false;
    for (const row of rows) if (!ours.has(row.pid) && ours.has(row.ppid)) { ours.add(row.pid); grew = true; }
  }
  return rows.filter(row => ours.has(row.pid)).map(row => path.basename(row.name));
}

test("a fresh computer is ready for its first run with OpenCode installed and none started", { timeout: 60000, skip }, async t => {
  const { computer } = await bench(t, { agents: true });
  const lab = await computer("Fresh");
  const program = path.join(lab.home, "engine", pin.version, process.platform === "win32" ? "opencode.exe" : "opencode");
  fs.mkdirSync(path.dirname(program), { recursive: true });
  // (Windows links only with a privilege: a copy there.)
  if (process.platform === "win32") fs.copyFileSync(fs.realpathSync(pinned), program);
  else fs.symlinkSync(fs.realpathSync(pinned), program);
  // (The stand-in engine's record isn't this box's: it runs no engine.)
  fs.rmSync(path.join(lab.home, "run", "engine.json"), { force: true });
  const started = lab.start();
  const ask = lab.connect(await started.ready());
  let said;
  await until(async () => {
    said = (await ask("GET", "kuvo/setup/ready", undefined, { "x-kuvo-from": "app" })).json;
    return said?.ready;
  }, () => `The first run never became ready: ${JSON.stringify(said)}`, 30000, 250);
  // (OpenCode's side says at once; a coding agent still listing its models doesn't hold it back.)
  assert.deepEqual([said.runs, said.needsYou, said.pending.includes("engine")], [true, [], false]);
  assert.deepEqual(under(started.child.pid).filter(name => /opencode/i.test(name)), [], "no OpenCode was started for it");
});

test("a fresh computer with another signed-in agent is ready without OpenCode", {
  timeout: 60000, skip: boxBinary().typescript,
}, async t => {
  const { computer } = await bench(t, { agents: true });
  const lab = await computer("Fresh without OpenCode");
  fs.rmSync(path.join(lab.home, "run", "engine.json"), {force:true});
  const started = lab.start();
  const ask = lab.connect(await started.ready());
  let said;
  await until(async () => {
    said = (await ask("GET", "kuvo/setup/ready", undefined, {"x-kuvo-from":"app"})).json;
    return said?.ready;
  }, () => `The first run never became ready: ${JSON.stringify(said)}`, 30000, 250);
  assert.deepEqual([said.runs, said.needsYou, said.pending.includes("engine")], [true, [], false]);
  assert.deepEqual(under(started.child.pid).filter(name => /opencode/i.test(name)), []);
});
