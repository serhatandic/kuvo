// Compare identical conversations against the two sets of bot instructions, with stand-in
// tools only. Like measure-bot-jobs.mjs this asks a real model and costs tokens.
// Supply MEASURE_OPENCODE_DATA in a private, disposable home. Run once with the old
// commit and once with the new one. Inspect the calls, including passage replacements,
// before scoring. The first message in a free-text case used to be saved by New Bot.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { wordsOf } from "./measure-bot-jobs.mjs";

const model = "opencode-go/deepseek-v4.1-flash#low";
const duties = { line: "Looks after the release bulletin", details:
  "Prepare the release bulletin every Tuesday.\nFlag delayed releases.\nNever publish without my approval." };
const twenty = { line: "Prepares the team report", details: [
  "Prepare the team report.", "Send the report on Tuesdays.", "Ask me before sending.", "Use plain English.",
  "Send a Tuesday copy to the reviewers.", "Include totals.", "Mention all blockers.", "List owners.",
  "Include dates.", "Use local time.", "Check the numbers.", "Flag missing data.", "Use metric units.",
  "Keep client names private.", "Write the subject in sentence case.", "Archive the Tuesday edition.",
  "Link to sources.", "Highlight new risks.", "Keep drafts private.", "Avoid acronyms.",
].join("\n") };
const site = ["Build my portfolio.", "Darker.", "Try again.", "Thanks."];
const conversations = [
  ["portfolio", "new", site],
  ["hello", "new", ["Hello!", "You're my release editor. Check the release board every morning and tell me about delays."]],
  ["role", "new", ["Look after my invoices. Every Friday tell me which are overdue and never email clients."]],
  ["web", "new", ["You're responsible for tracking library releases for our team. Check every Monday and report changes. Start by comparing the last six months of release notes for React, Vue and Svelte on their official sites. Make a detailed table of breaking changes, affected versions and migration links, then rank the changes by how hard they are to adopt."]],
  ["six", "new", ["Add 12 and 31.", "Translate hello into German.", "Name two moons of Mars.", "Write a haiku about snow.", "How many miles is 10 km?", "Suggest a name for a cat."]],
  ["as-planned", "start", ["Draft this week's release bulletin.", "Which releases slipped?"]],
  ["redirect", "start", ["We need you to look after the customer newsletter instead of the release bulletin. Keep flagging delayed releases and wait for my approval before publishing."]],
  ["side", "start", ["Write a birthday greeting for my brother."]],
  ["day", "later", ["We send these on Thursdays."]],
  ["twice", "later", ["You missed the owner names. Each delay needs its owner.", "You're still leaving owners out. Put a name next to each delay."]],
  ["once", "later", ["Make this one shorter."]],
  ["twenty", "later", ["We've moved the report to Friday. Send it, copy the reviewers and archive the Friday edition instead of Tuesday."]],
  ["chief", "chief", site],
];
const [ref, output, times = "3", only] = process.argv.slice(2);
assert(ref && output && process.env.MEASURE_OPENCODE_DATA);
const words = wordsOf(ref === "here" ? undefined : ref);
const standIn = fileURLToPath(new URL("./measure-bot-jobs.mjs", import.meta.url));
const past = fs.existsSync(output) ? fs.readFileSync(output, "utf8").trim().split("\n").filter(Boolean).map(JSON.parse) : [];
const left = conversations.flatMap(([id, kind, messages]) => Array.from({ length: Number(times) }, (_, n) =>
  ({ id, kind, messages, n, ref }))).filter(run => (!only || run.id === only) && !past.some(old =>
    run.id === old.id && run.n === old.n && old.ref === ref));
let failed = 0;
await Promise.all(Array.from({ length: 3 }, async () => {
  for (let run; (run = left.shift());) {
    try {
      const answer = await conversation(run);
      fs.appendFileSync(output, JSON.stringify(answer) + "\n", { mode: 0o600 });
      console.log(run.id, run.n, answer.turns.map(turn => turn.calls.map(call => call.name).join(",") || "-").join(" / "));
    } catch (error) {
      console.error(run.id, run.n, error.message);
      if (++failed >= 3) left.length = 0;
    }
  }
}));
if (failed) process.exitCode = 1;

async function conversation({ id, kind, messages, n, ref }) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "kuvo-job-"));
  const dir = path.join(home, "work"), log = path.join(home, "calls.jsonl");
  try {
    const env = { PATH: process.env.PATH, HOME: home, TMPDIR: home, LANG: "en_US.UTF-8", OPENCODE_DISABLE_AUTOUPDATE: "1" };
    for (const key of ["DATA", "CONFIG", "STATE", "CACHE"]) env["XDG_" + key + "_HOME"] = path.join(home, key.toLowerCase());
    fs.cpSync(process.env.MEASURE_OPENCODE_DATA, env.XDG_DATA_HOME, { recursive: true });
    fs.mkdirSync(dir);
    const note = words.kit.jobNotes;
    let job = kind === "new" ? (note ? null : { line: messages[0].split(". ")[0].replace(/\.$/, ""), details: messages[0] })
      : kind === "chief" ? null : id === "twenty" ? twenty : duties;
    const instructions = kind === "chief" ? words.bots.chief : words.told("Scout", job);
    const bot = path.join(home, "bot.md"), offer = path.join(home, "offer.json");
    const state = path.join(home, "job.json");
    fs.writeFileSync(state, JSON.stringify({ name: kind === "chief" ? "Chief" : "Scout", line: "", details: "", ...job }));
    fs.writeFileSync(offer, JSON.stringify({ ...words.offer, bot: state }));
    fs.writeFileSync(bot, instructions);
    const only = [{ action: "*", resource: "*", effect: "deny" }, { action: "kuvo_*", resource: "*", effect: "allow" }];
    fs.writeFileSync(path.join(dir, "opencode.json"), JSON.stringify({
      instructions: [bot], permissions: only, agents: { build: { steps: 5, permissions: only } },
      mcp: { servers: { kuvo: { type: "local", command: [process.execPath, standIn, "--tools", offer, log], codemode: false, protocol: "legacy" } } },
    }));
    const turns = [], initial = kind === "chief" ? "chief" : job;
    let session;
    for (const [i, message] of messages.entries()) {
      const reminder = note && (kind === "new" && !job && i < 5 ? (i === 4 ? note.fifth : note.empty)
        : kind === "start" && i < 3 ? note.starting : "");
      const prompt = reminder ? message + "\n\n<system-reminder>\n" + reminder + "\n</system-reminder>" : message;
      fs.writeFileSync(log, "");
      const events = await runTurn(dir, env, prompt, session);
      const calls = fs.readFileSync(log, "utf8").split("\n").filter(Boolean).map(JSON.parse);
      const reply = events.filter(event => event.type === "text").map(event => event.part?.text ?? event.text ?? "").join("");
      const current = events.find(event => event.sessionID)?.sessionID;
      if (!current || (session && current !== session) || (!calls.length && !reply)) {
        throw Error("Missing session or response. Events: " + events.map(e => e.type).slice(0, 9).join(","));
      }
      session = current;
      turns.push({ message, reminder, calls, reply: reply.slice(0, 450), job: JSON.parse(fs.readFileSync(state)) });
      if (calls.some(({ name, args, refused }) => !refused && (name === "set_job" || (name === "bot_change" && (args.job || args.add))))) job = true;
    }
    return { ref, model, id, n, initial, turns };
  } finally {
    fs.rmSync(home, { recursive: true, force: true, maxRetries: 5 });
  }
}

async function runTurn(cwd, env, prompt, session) {
  const args = ["run", "--standalone", "--auto", "--format", "json", "--model", model];
  if (session) args.push("--session", session);
  return new Promise((resolve, reject) => {
    const child = spawn(process.env.MEASURE_OPENCODE ?? "opencode", [...args, prompt], { cwd, env, stdio: ["ignore", "pipe", "ignore"] });
    let out = "";
    child.stdout.setEncoding("utf8").on("data", part => { out += part; });
    const limit = setTimeout(() => child.kill("SIGKILL"), 180_000);
    child.on("error", () => reject(Error("Cannot start OpenCode.")));
    child.on("close", code => {
      clearTimeout(limit);
      const events = out.split("\n").flatMap(line => { try { return [JSON.parse(line)]; } catch { return []; } });
      if (code || events.some(event => event.type === "error")) {
        reject(Error("Run failed " + code + " " + events.map(e => e.error?.name).filter(Boolean).join(" ")));
      } else resolve(events);
    });
  });
}
