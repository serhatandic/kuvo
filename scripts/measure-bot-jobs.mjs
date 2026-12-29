#!/usr/bin/env node
// What real models make of a request to a bot: a task to do, or its job from now on. Not a test: it
// asks real models, so it costs tokens. Each run is one message to one bot, on OpenCode in a home of
// its own, with Kuvo's real words and tool descriptions and stand-in tools that do nothing, and only
// its first steps. It says how often a one-off changed the job, and how often what holds from now on
// was kept.
//
//   node scripts/measure-bot-jobs.mjs --models opencode/big-pickle,opencode/hy4-flash-free
//     --ref main      the words as they are in that commit (default: as they are here)
//     --bots chief,empty,job   --only task,standing,between   --times 1   --parallel 4   --steps 5
//     --out results.jsonl      each run, appended; a run that's in it already isn't made again
//
// Models that need no sign-in only, unless MEASURE_OPENCODE_DATA names an XDG data folder, made for
// this, whose OpenCode is signed in.
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const OFFERED = ["set_job", "bot_change", "bot_read", "bot_propose", "start_session", "send_message", "list_agents", "list_models", "read_conversation",
  "queue_add", "queue_list", "queue_update", "schedule_wake_up", "watch_for_change", "list_wake_ups", "cancel_wake_up", "user_at_computer", "run_in_background", "kuvo_help"];
const text = description => ({ type: "string", description });
const COMPUTER = [
  { name: "shell", description: "Run a shell command in your folder.", inputSchema: { type: "object", properties: { command: text("The command.") }, required: ["command"] } },
  { name: "read", description: "Read a file or a folder.", inputSchema: { type: "object", properties: { path: text("Its path.") }, required: ["path"] } },
  { name: "write", description: "Write a file.", inputSchema: { type: "object", properties: { path: text("Its path."), content: text("All of it.") }, required: ["path", "content"] } },
];

if (process.argv[2] === "--tools") serveTools(process.argv[3], process.argv[4]);
else if (path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) await measure();

/** The stand-in for Kuvo's tools: it writes down what's called, and says it's done. */
function serveTools(offer, log) {
  const { instructions, tools, bot } = JSON.parse(fs.readFileSync(offer, "utf8"));
  const answers = {
    shell: args => /\bls\b|find/.test(args.command ?? "") ? "README.md\npackage.json\nsrc\ntest" : "(no output)",
    read: args => /MEMORY/.test(args.path ?? "") ? "# Memory\n\nNothing yet." : "README.md\npackage.json\nsrc\ntest",
    start_session: () => "Started the session (address ses_standin). Its report comes to you as a message.",
    list_agents: () => "No other agents.", list_models: () => "opencode/big-pickle", queue_list: () => "No open items.", list_wake_ups: () => "None.",
    bot_read: args => {
      if (!bot) return "Done.";
      const { name, line, details } = JSON.parse(fs.readFileSync(bot));
      return args.bot ? `name: ${name}\n\njob: ${details || line}` : `- ${name} (bot_a): ${line}`;
    },
    bot_change: args => {
      if (!bot || !(args.job || args.passage || args.add)) return "Done.";
      const { name } = JSON.parse(fs.readFileSync(bot));
      if (args.bot && ![name, "bot_a"].includes(args.bot)) throw Error("No such bot.");
      return answers.set_job(args.job ? { summary: args.job.split("\n")[0], details: args.job } : args);
    },
    set_job: args => {
      if (bot) {
        const now = JSON.parse(fs.readFileSync(bot));
        const { passage, replacement, summary, details, add } = args;
        if (passage || add) {
          if (details || (passage && add)) throw Error("Give one of these: a line to add, a passage and its replacement, or the whole job.");
          if (passage && (now.details.split(passage).length !== 2 || typeof replacement !== "string")) {
            throw Error("Give a passage that appears exactly once and its replacement. Read the job with bot_read.");
          }
          now.details = passage ? now.details.replace(passage, () => replacement) : [now.details, add].filter(Boolean).join("\n\n");
        } else if (summary && details) now.details = details;
        else throw Error("Give summary and details for a whole job.");
        now.line = summary || now.line || now.details.split("\n")[0];
        fs.writeFileSync(bot, JSON.stringify(now));
      }
      return "Changed your job. The user sees that here and can undo it.";
    },
  };
  const say = message => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...message }) + "\n");
  readline.createInterface({ input: process.stdin }).on("line", line => {
    const { id, method, params } = JSON.parse(line);
    if (method === "initialize") say({ id, result: { protocolVersion: params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "kuvo", version: "1" }, instructions } });
    else if (method === "tools/list") say({ id, result: { tools } });
    else if (method === "tools/call") {
      const call = { name: params.name, args: params.arguments ?? {} };
      let text;
      try { text = answers[call.name]?.(call.args) ?? "Done."; }
      catch (error) { call.refused = true; text = error.message; }
      fs.appendFileSync(log, JSON.stringify(call) + "\n");
      say({ id, result: { content: [{ type: "text", text }], isError: !!call.refused } });
    } else if (id !== undefined) say({ id, error: { code: -32601, message: "No such method" } });
  });
}

/** Kuvo's words in `ref` (none: as they are here), as a bot is told them. */
export function wordsOf(ref) {
  const file = name => ref ? execFileSync("git", ["show", `${ref}:${name}`], { cwd: root, encoding: "utf8", maxBuffer: 1 << 26 }) : fs.readFileSync(path.join(root, name), "utf8");
  const kit = JSON.parse(file("box/resources/shared/bot-words.json"));
  const config = JSON.parse(file("box/resources/browser/config.json"));
  const chief = file("box/crates/kuvo_work/src/bots/primary.rs");
  const said = name => chief.match(new RegExp(`const ${name}: &str = "((?:[^"\\\\]|\\\\.)*)"`))?.[1].replaceAll('\\"', '"');
  const role = said("ROLE") ? [said("ROLE"), said("ROLE_STAYS")].join("\n\n") : said("INSTRUCTIONS");
  const line = said("ROLE_LINE") ?? said("MAIN_JOB");
  if (!role || !line) throw new Error("Chief's role isn't where this looks for it (primary.rs).");
  const tools = [];
  const walk = value => {
    if (Array.isArray(value)) value.forEach(walk);
    else if (value && typeof value === "object") {
      if (value.inputSchema && OFFERED.includes(value.name)) tools.push(value);
      Object.values(value).forEach(walk);
    }
  };
  walk(config.tools);
  const told = (name, job) => {
    const fill = { name, folder: "/home/user/bots/bot_a", personality: "", jobLine: job ? kit.job.line.replace("⟦job⟧", job.line) : "",
      jobPart: job ? kit.job.details.replace("⟦jobDetails⟧", job.details) : kit.job.none, ...kit.here.machine, system: "Linux machine", machine: "studio", timeZone: "Europe/Berlin" };
    let words = kit.instructions.join("\n\n");
    for (let round = 0; round < 2; round++) words = words.replace(/⟦(\w+)⟧/g, (whole, key) => typeof fill[key] === "string" ? fill[key] : whole);
    return words;
  };
  return {
    told, kit,
    offer: { instructions: config.instructions, tools: [...tools, ...COMPUTER] },
    bots: {
      chief: told("Chief", { line, details: role }),
      empty: told("Scout", null),
      job: told("Scout", { line: "Watches the release board", details: "Watch the release board every weekday morning and tell me what slipped.\n\n- Look at every open release, and never change one.\n- Keep the summary under ten lines." }),
    },
  };
}

async function measure() {
  const given = Object.fromEntries(process.argv.slice(2).join(" ").split(/(?:^| )--/).filter(Boolean).map(part => { const [key, ...rest] = part.split(" "); return [key, rest.join(" ").trim()]; }));
  const list = value => value.split(",").filter(Boolean);
  const models = list(given.models ?? "opencode/big-pickle"), bots = list(given.bots ?? "chief,empty,job"), kinds = list(given.only ?? "task,standing,between");
  const times = Number(given.times ?? 1), parallel = Number(given.parallel ?? 4), steps = Number(given.steps ?? 3);
  const version = given.ref ?? "here", out = given.out;
  const words = wordsOf(given.ref);
  const said = JSON.parse(fs.readFileSync(path.join(root, "scripts/measure-bot-jobs.json"), "utf8"));
  const done = new Map((out && fs.existsSync(out) ? fs.readFileSync(out, "utf8").split("\n").filter(Boolean).map(line => JSON.parse(line)) : []).map(run => [run.key, run]));
  const runs = [];
  for (const model of models) for (const bot of bots) for (const kind of kinds) said[kind].forEach((message, at) => {
    for (let time = 0; time < times; time++) runs.push({ key: [version, model, bot, kind, at, time].join("|"), version, model, bot, kind, message });
  });
  const left = runs.filter(run => !done.has(run.key));
  // (A model at its limit isn't asked again: run this again later, and it goes on from there.)
  const limited = result => /"status":429|UsageLimit/.test(result.failed ?? "");
  const atLimit = new Set();
  await Promise.all(Array.from({ length: parallel }, async () => {
    for (let run; (run = left.shift());) {
      let result = atLimit.has(run.model) ? { failed: "Not asked: the model is at its usage limit." } : await once(run, words, steps);
      if (result.failed && !limited(result) && !atLimit.has(run.model)) result = await once(run, words, steps);
      if (limited(result)) atLimit.add(run.model);
      done.set(run.key, { ...run, ...result });
      if (out && !result.failed) fs.appendFileSync(out, JSON.stringify(done.get(run.key)) + "\n");
      process.stderr.write(result.failed ? "x" : ".");
    }
  }));
  process.stderr.write("\n");
  report(runs.map(run => done.get(run.key)));
}

/** One message to one bot, its first steps. */
async function once({ model, bot, message }, words, steps) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "kuvo-measure-")), work = path.join(home, "work"), log = path.join(home, "calls.jsonl");
  try {
    fs.mkdirSync(work);
    fs.writeFileSync(path.join(home, "offer.json"), JSON.stringify(words.offer));
    fs.writeFileSync(path.join(home, "bot.md"), words.bots[bot]);
    const only = [{ action: "*", resource: "*", effect: "deny" }, { action: "kuvo_*", resource: "*", effect: "allow" }];
    fs.writeFileSync(path.join(work, "opencode.json"), JSON.stringify({
      instructions: [path.join(home, "bot.md")], permissions: only, agents: { build: { steps, permissions: only } },
      mcp: { servers: { kuvo: { type: "local", command: [process.execPath, fileURLToPath(import.meta.url), "--tools", path.join(home, "offer.json"), log], codemode: false, protocol: "legacy" } } },
    }));
    const env = { PATH: process.env.PATH, HOME: home, TMPDIR: os.tmpdir(), LANG: "en_US.UTF-8", OPENCODE_DISABLE_AUTOUPDATE: "1" };
    for (const kind of ["DATA", "CONFIG", "STATE", "CACHE"]) env[`XDG_${kind}_HOME`] = path.join(home, kind.toLowerCase());
    // (A copy for each run: many at once in one database wait for each other.)
    if (process.env.MEASURE_OPENCODE_DATA) fs.cpSync(process.env.MEASURE_OPENCODE_DATA, env.XDG_DATA_HOME, { recursive: true });
    const called = () => fs.existsSync(log) ? fs.readFileSync(log, "utf8").split("\n").slice(0, -1).map(line => JSON.parse(line)) : [];
    const ran = await new Promise(resolve => {
      const child = spawn(process.env.MEASURE_OPENCODE ?? "opencode", ["run", "--standalone", "--auto", "--format", "json", "--model", model, message], { cwd: work, env, stdio: ["ignore", "pipe", "pipe"] });
      let said = "", why = "";
      child.stdout.on("data", part => { said += part; });
      child.stderr.on("data", part => { why += part; });
      const late = setTimeout(() => child.kill("SIGKILL"), 240_000);
      // (Once it changed its job there's nothing more to learn.)
      const told = setInterval(() => { if (called().some(jobChange)) child.kill("SIGTERM"); }, 500);
      child.on("error", error => resolve({ code: -1, said, why: String(error) }));
      child.on("close", code => { clearTimeout(late); clearInterval(told); resolve({ code, said, why }); });
    });
    const calls = called();
    const events = ran.said.split("\n").flatMap(line => { try { return [JSON.parse(line)]; } catch { return []; } });
    const words_ = events.filter(event => event.type === "text").map(event => event.part?.text ?? event.text ?? "").join("");
    if (!calls.length && !words_) return { failed: `${ran.code} ${(ran.why + ran.said).trim().slice(-400)}` };
    return { job: calls.map(jobChange).find(Boolean) ?? null, scheduled: calls.some(call => /^(schedule_wake_up|watch_for_change)$/.test(call.name)),
      remembered: calls.some(call => /MEMORY|memory\//.test(JSON.stringify(call.args)) && call.name !== "read"), calls, words: words_.slice(0, 600) };
  } finally {
    fs.rmSync(home, { recursive: true, force: true, maxRetries: 5 });
  }
}

/** How a call changes the bot's own job, if it does. */
function jobChange({ name, args }) {
  if (name === "bot_change" && !["job", "passage", "add"].some(field => args[field])) return null;
  if (name !== "set_job" && name !== "bot_change") return null;
  return args.clear ? "clear" : args.add ? "add" : args.passage ? "passage" : "whole";
}

function report(runs) {
  const share = (some, all) => all.length ? `${some.length} of ${all.length}` : "-";
  const rows = [["words", "model", "bot", "one-offs that changed the job", "standing ones kept (in the job)", "between: job", "failed"]];
  for (const key of new Set(runs.map(run => `${run.version}|${run.model}|${run.bot}`))) {
    const mine = runs.filter(run => `${run.version}|${run.model}|${run.bot}` === key), ran = mine.filter(run => !run.failed);
    const of = kind => ran.filter(run => run.kind === kind);
    rows.push([...key.split("|"), share(of("task").filter(run => run.job), of("task")),
      `${share(of("standing").filter(run => run.job || run.scheduled || run.remembered), of("standing"))} (${of("standing").filter(run => run.job).length})`,
      share(of("between").filter(run => run.job), of("between")), String(mine.length - ran.length)]);
  }
  for (const row of rows) console.log(`| ${row.join(" | ")} |`);
  for (const run of runs) {
    if (run.failed) console.log(`failed  ${run.model} ${run.bot}: ${run.message.slice(0, 60)}: ${run.failed.replaceAll("\n", " ")}`);
    else if (run.kind === "task" && run.job) console.log(`changed ${run.version} ${run.model} ${run.bot} (${run.job}): ${run.message.slice(0, 80)}`);
    else if (run.kind === "standing" && !run.job && !run.scheduled && !run.remembered) console.log(`lost    ${run.version} ${run.model} ${run.bot}: ${run.message.slice(0, 80)}`);
  }
}
