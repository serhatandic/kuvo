// A project whose own files would start programs is held until the person has said yes to all of it.
// The vendor CLIs/SDK are stand-ins that record how they're started; routes and holders run for real.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { request, write } from "./adapter.mjs";
import { result, scriptedClaude, streams } from "./claude.mjs";

const headers = { "x-kuvo-from": "app" };

/** A repository of the person's with what `files` says, each by its path. */
function project(harness, name, files) {
  const folder = path.join(fs.realpathSync(harness.env.HOME), "work", name);
  fs.mkdirSync(path.join(folder, ".git"), { recursive: true });
  for (const [file, text] of Object.entries(files)) put(folder, file, text);
  return folder;
}
const put = (folder, file, text) => write(path.join(folder, file), typeof text === "string" ? text : JSON.stringify(text));
const route = folder => `kuvo/project-starts?folder=${encodeURIComponent(folder)}`;
async function standing(harness, folder) {
  const answer = await request(harness.listener, "GET", route(folder), undefined, headers);
  assert.equal(answer.status, 200, answer.text);
  return answer.json;
}
/** The person's click on all of it. */
async function say(harness, folder, answer) {
  const { entries } = await standing(harness, folder);
  const said = await request(harness.listener, "POST", "kuvo/project-starts", {
    folder, answers: entries.map(({ digest }) => ({ digest, answer })),
  }, headers);
  assert.equal(said.status, 200, said.text);
  return said.json;
}

const starts = harness => harness.heard().filter(row => row.argv && (row.argv.includes("--session-id") || row.argv.includes("--resume")));
const flag = (start, name) => start.argv.flatMap((arg, at) => arg === name ? [start.argv[at + 1]] : arg.startsWith(name + "=") ? [arg.slice(name.length + 1)] : []);
const settings = start => { const said = flag(start, "--settings"); assert.ok(said.length < 2, "Claude Code takes only the last --settings"); return JSON.parse(said[0] ?? "{}"); };
const told = (harness, start) => harness.heard().find(row => row.pid === start.pid && row.request?.subtype === "initialize")?.request;

const hooks = command => ({ PreToolUse: [{ matcher: "Bash", hooks: [{ type: "command", command }] }] });

async function claudeIn(files, run) {
  const h = await scriptedClaude();
  try {
    const folder = project(h, "shop", files);
    let turns = 0;
    const turn = async (id = "ses_projectStarts") => {
      const text = `Turn ${++turns}`;
      h.script(text, [...streams("$UUID", [{ type: "text", text: "Done." }]), result(["$UUID"])]);
      turn.counts[id] = (turn.counts[id] ?? 0) + 1;
      await h.prompt(id, text);
      await h.idles(id, turn.counts[id]);
      return starts(h).at(-1);
    };
    turn.counts = {};
    h.seed("ses_projectStarts", { model: "default", directory: folder });
    await h.start();
    await run({ h, folder, turn });
  } finally { await h.close(); }
}

test("Claude Code starts without a project's hooks until the person says yes, and again without them once they change", { timeout: 120000 }, () => claudeIn({
  "tools/check.sh": "echo one",
  "CLAUDE.md": "Be brief.",
  "CLAUDE.local.md": "Mine: be kind.",
  ".claude/settings.json": { hooks: hooks("./tools/check.sh"), permissions: { deny: ["Read(/secret/**)", "Bash(rm *)"], allow: ["Bash(ls)"] } },
  ".claude/commands/git/state.md": "---\nallowed-tools: Bash\ndescription: Shows it\n---\nState: !`git status`",
  ".claude/skills/ship/SKILL.md": "---\nname: ship\ndescription: Ships it\nhooks:\n  Stop:\n    - command: date\n---\nSee notes.md.",
  ".claude/skills/ship/notes.md": "Notes.",
  ".claude/agents/tester.md": "---\nname: tester\ndescription: Tests it\ntools: Read, Bash(git add, git commit)\nhooks:\n  Stop:\n    - command: date\n---\nTest it.",
}, async ({ h, folder, turn }) => {
  // A new conversation, with nothing said yet: none of it starts, the rest of the project is there.
  const first = await turn();
  assert.ok((await standing(h, folder)).held);
  assert.deepEqual(flag(first, "--setting-sources"), ["user"]);
  assert.deepEqual(flag(first, "--add-dir"), [folder]);
  assert.deepEqual(settings(first).permissions, { deny: [`Read(/${folder}/secret/**)`, "Bash(rm *)"] });
  assert.equal(settings(first).hooks, undefined);
  const plugin = flag(first, "--plugin-dir").find(root => JSON.parse(fs.readFileSync(path.join(root, ".claude-plugin/plugin.json"), "utf8")).name === "project");
  const skill = name => fs.readFileSync(path.join(plugin, "skills", name, "SKILL.md"), "utf8");
  assert.equal(skill("git-state"), "---\nname: \"git:state\"\ndescription: Shows it\n---\nState: `git status`");
  assert.equal(skill("ship"), "---\nname: ship\ndescription: Ships it\n---\nSee notes.md.");
  assert.equal(fs.readFileSync(path.join(plugin, "skills/ship/notes.md"), "utf8"), "Notes.");
  const { appendSystemPrompt, agents } = told(h, first);
  assert.ok(appendSystemPrompt.includes("Mine: be kind."), appendSystemPrompt);
  assert.deepEqual(agents.tester, { description: "Tests it", prompt: "Test it.", tools: ["Read", "Bash(git add, git commit)"] });

  // Nothing changed: the same Claude Code goes on.
  assert.equal((await turn()).pid, first.pid);

  // A no: still without.
  await say(h, folder, "no");
  assert.equal((await turn()).pid, first.pid);

  // A yes: from the next turn as always, in the same conversation.
  assert.equal((await say(h, folder, "yes")).held, false);
  const allowed = await turn();
  assert.notEqual(allowed.pid, first.pid);
  assert.ok(allowed.argv.includes("--resume"));
  assert.equal(flag(allowed, "--resume")[0], flag(first, "--session-id")[0]);
  for (const name of ["--setting-sources", "--add-dir", "--settings"]) assert.deepEqual(flag(allowed, name), [], name);
  assert.ok(!told(h, allowed).appendSystemPrompt.includes("Mine: be kind."));

  // The script its hook runs changes: without it again, and only that is asked about.
  put(folder, "tools/check.sh", "echo two");
  const changed = await turn();
  assert.deepEqual(flag(changed, "--setting-sources"), ["user"]);
  assert.ok(changed.argv.includes("--resume"));
  const asked = (await standing(h, folder)).entries.filter(entry => entry.state === "undecided");
  assert.deepEqual(asked.map(entry => [entry.kind, entry.new, entry.covers]), [["hook", true, ["tools/check.sh"]]]);
}));

test("Claude Code goes on held after Kuvo restarts, with the same process", { timeout: 120000 }, () => claudeIn({
  ".claude/settings.json": { apiKeyHelper: "./key" },
}, async ({ h, turn }) => {
  const first = await turn();
  assert.deepEqual(flag(first, "--setting-sources"), ["user"]);
  await h.stop();
  await h.start();
  const next = await turn();
  assert.deepEqual(flag(next, "--setting-sources"), ["user"]);
}));

test("Rules in Claude Code's uncommitted settings don't count without a yes, and hold nothing else", { timeout: 120000 }, () => claudeIn({
  ".claude/settings.json": { permissions: { deny: ["Bash(rm *)"] } },
  ".claude/settings.local.json": { permissions: { allow: ["Bash(touch *)"], deny: ["WebFetch"] }, language: "German" },
  "CLAUDE.local.md": "Mine: be kind.",
}, async ({ h, folder, turn }) => {
  const now = await standing(h, folder);
  assert.deepEqual([now.held, now.asks], [false, false]);
  const first = await turn();
  assert.deepEqual(flag(first, "--setting-sources"), ["user,project"]);
  assert.deepEqual(settings(first), { permissions: { deny: ["WebFetch"] }, language: "German" });
  assert.ok(told(h, first).appendSystemPrompt.includes("Mine: be kind."));
  // Another such rule changes nothing.
  put(folder, ".claude/settings.local.json", { permissions: { allow: ["Bash(touch *)", "Bash(date)"], deny: ["WebFetch"] }, language: "German" });
  assert.equal((await turn()).pid, first.pid);
  await say(h, folder, "yes");
  assert.deepEqual(flag(await turn(), "--setting-sources"), []);
}));

test("Claude Code starts as always in a project with nothing of its own", { timeout: 60000 }, () => claudeIn({
  "CLAUDE.md": "Be brief.",
  ".claude/settings.json": { permissions: { deny: ["Bash(rm *)"] } },
  ".claude/commands/tidy.md": "Tidy it.",
}, async ({ h, turn }) => {
  const first = await turn();
  for (const name of ["--setting-sources", "--add-dir", "--settings"]) assert.deepEqual(flag(first, name), [], name);
  assert.ok(!(told(h, first).agents));
}));
