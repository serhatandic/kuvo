// What runs for sessions besides their turns, as a place that runs work keeps it for the box: a
// file for each session. A scenario is a place of its own, beside the coding agents'.
import fs from "node:fs";
import path from "node:path";
import { write } from "./adapter.mjs";

const PLACE = "fixture";

export const runningFolder = home => path.join(home, "run", "work", "background");

/** Has just `sessions` (`{ ses_a: { commands, subagents, tasks } }`) running, by the scenario's word. */
export function saveRunning(home, sessions) {
  const folder = runningFolder(home);
  fs.mkdirSync(folder, { recursive: true });
  const wanted = new Set(Object.keys(sessions).map(session => `${PLACE}.${session}.json`));
  for (const name of fs.readdirSync(folder)) {
    if (name.startsWith(PLACE + ".") && name.endsWith(".json") && !wanted.has(name)) fs.rmSync(path.join(folder, name));
  }
  for (const [session, work] of Object.entries(sessions)) {
    // (Whole at once: the box reads as it's told of the change.)
    const file = path.join(folder, `${PLACE}.${session}.json`), staged = path.join(folder, `.${session}.staged`);
    write(staged, JSON.stringify(work));
    fs.renameSync(staged, file);
  }
}

/** What a scenario's place has running, by session. */
export function savedRunning(home) {
  const folder = runningFolder(home);
  return Object.fromEntries((fs.existsSync(folder) ? fs.readdirSync(folder) : [])
    .filter(name => name.startsWith(PLACE + ".") && name.endsWith(".json"))
    .map(name => [name.slice(PLACE.length + 1, -".json".length), JSON.parse(fs.readFileSync(path.join(folder, name), "utf8"))]));
}
