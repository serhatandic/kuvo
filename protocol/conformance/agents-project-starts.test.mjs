// A project whose own files would start programs is held until the person has said yes to all of it.
// The vendor CLIs/SDK are stand-ins that record how they're started; routes and holders run for real.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { request, write } from "./adapter.mjs";
import { result, scriptedClaude, streams } from "./claude.mjs";
import { scriptedCodex } from "./codex.mjs";
import { scriptedCursor } from "./cursor.mjs";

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

async function codexIn(files, run) {
  const h = await scriptedCodex();
  try {
    const folder = project(h, "shop", files);
    const id = "ses_projectStarts";
    let turns = 0;
    /** One turn: what the thread was started or resumed with for it, if it was, and the turn's words. */
    const turn = async () => {
      const before = h.heard().length;
      await h.prompt(id, `Turn ${++turns}`);
      await h.idles(id, turns);
      const sent = h.heard().slice(before).map(line => line.message).filter(Boolean);
      return {
        opened: sent.findLast(message => ["thread/start", "thread/resume"].includes(message.method)),
        words: sent.find(message => message.method === "turn/start").params.input.map(part => part.text ?? "").join("\n"),
      };
    };
    h.seed(id, { directory: folder });
    await h.start();
    await run({ h, folder, turn });
  } finally { await h.close(); }
}
const trust = (opened, folder) => opened.params.config.projects?.[process.platform === "win32" ? folder.toLowerCase() : folder]?.trust_level;

test("Codex has a project's own settings only once the person says yes, whatever the folder's trust", { timeout: 120000 }, () => codexIn({
  "tools/serve.sh": "echo one",
  "AGENTS.md": "Be brief.",
  ".codex/config.toml": '[mcp_servers.notes]\ncommand = "./tools/serve.sh"\n',
  ".codex/agents/tester.toml": 'name = "tester"\ndescription = "Tests it"\ndeveloper_instructions = "Test it."\n[mcp_servers.more]\ncommand = "date"\n',
}, async ({ h, folder, turn }) => {
  // The terminal's answer about the folder isn't the person's yes here.
  const settings = path.join(h.root, ".codex/config.toml");
  const own = `[projects.${JSON.stringify(folder)}]\ntrust_level = "trusted"\n`;
  write(settings, own);

  const first = (await turn()).opened;
  assert.equal(first.method, "thread/start");
  assert.ok((await standing(h, folder)).held);
  assert.equal(trust(first, folder), "untrusted");
  assert.equal(first.params.sandbox, "read-only");
  assert.ok(first.params.developerInstructions.includes("Be brief."), first.params.developerInstructions);
  assert.equal(first.params.config["agents.tester.description"], "Tests it");
  assert.equal(fs.readFileSync(first.params.config["agents.tester.config_file"], "utf8"), 'developer_instructions = "Test it."\n');

  // Nothing changed, and a no: the thread goes on as it is.
  assert.equal((await turn()).opened, undefined);
  await say(h, folder, "no");
  assert.equal((await turn()).opened, undefined);

  // A yes: the same thread, from the next turn, with the project's own. It isn't told that the
  // project's instructions are gone.
  assert.equal((await say(h, folder, "yes")).held, false);
  const allowed = await turn();
  assert.equal(allowed.opened.method, "thread/resume");
  assert.equal(trust(allowed.opened, folder), "trusted");
  assert.ok(!allowed.opened.params.developerInstructions.includes("Be brief."));
  assert.equal(allowed.opened.params.config["agents.tester.config_file"], undefined);
  assert.ok(!allowed.words.includes("no longer hold"), allowed.words);

  // The script its server runs changes: without it again.
  put(folder, "tools/serve.sh", "echo two");
  const changed = (await turn()).opened;
  assert.equal(changed.method, "thread/resume");
  assert.equal(changed.params.threadId, allowed.opened.params.threadId);
  assert.equal(trust(changed, folder), "untrusted");

  assert.equal(fs.readFileSync(settings, "utf8"), own, "Codex's own settings were written to");
}));

test("Codex starts as always in a project with nothing of its own for it", { timeout: 60000 }, () => codexIn({
  "AGENTS.md": "Be brief.",
  ".claude/settings.json": { hooks: hooks("date") },
}, async ({ turn }) => {
  const { params } = (await turn()).opened;
  assert.equal(params.config.projects, undefined);
  assert.equal(params.sandbox, undefined);
  assert.ok(!params.developerInstructions.includes("Be brief."));
}));

const EVERY_SOURCE = ["project", "user", "team", "mdm", "plugins"];

async function grokBuildIn(files, run) {
  const h = await scriptedCursor();
  try {
    const folder = project(h, "shop", files);
    const id = "ses_projectStarts";
    let turns = 0;
    /** One turn: how its agent was made or resumed for it, if it was, and the turn's words. */
    const turn = async () => {
      const before = h.heard().length;
      await h.prompt(id, `Turn ${++turns}`);
      await h.idles(id, turns);
      const heard = h.heard().slice(before);
      return { opened: heard.findLast(line => ["create", "resume"].includes(line.op)), words: heard.find(line => line.op === "send").text };
    };
    h.seed(id, { directory: folder });
    write(path.join(h.home, "config/opencode/skills/mine/SKILL.md"), "---\nname: mine\ndescription: The person's\n---\nMine.");
    await h.start();
    await run({ h, folder, turn });
  } finally { await h.close(); }
}

test("Grok Build starts without a project's files until the person says yes, and again without them once they change", { timeout: 120000 }, () => grokBuildIn({
  "tools/check.sh": "echo one",
  "AGENTS.md": "Be brief.",
  ".cursor/hooks.json": { version: 1, hooks: { stop: [{ command: "./tools/check.sh" }] } },
  ".cursor/skills/ship/SKILL.md": "---\nname: ship\ndescription: Ships it\n---\nShip.",
  ".cursor/agents/tester.md": "---\nname: tester\ndescription: Tests it\nmodel: sonnet\n---\nTest it.",
}, async ({ h, folder, turn }) => {
  const first = await turn();
  assert.equal(first.opened.op, "create");
  assert.ok((await standing(h, folder)).held);
  assert.deepEqual(first.opened.sources, EVERY_SOURCE.slice(1));
  assert.deepEqual(first.opened.agents, { tester: { description: "Tests it", prompt: "Test it.", model: "inherit" } });
  // Its instructions, and where its skills and Kuvo's are, which the SDK lists as a project's.
  for (const text of ["Be brief.", "- ship: Ships it (", "- mine: The person's ("]) assert.ok(first.words.includes(text), `${text} in ${first.words}`);

  // Nothing changed, and a no: the same agent goes on, told once.
  const second = await turn();
  assert.equal(second.opened, undefined);
  assert.ok(!second.words.includes("Be brief."));
  await say(h, folder, "no");
  assert.equal((await turn()).opened, undefined);

  // A yes: the same agent, from the next turn, with the project's own files.
  assert.equal((await say(h, folder, "yes")).held, false);
  const allowed = await turn();
  assert.deepEqual([allowed.opened.op, allowed.opened.agentId], ["resume", first.opened.agentId]);
  assert.deepEqual(allowed.opened.sources, EVERY_SOURCE);
  assert.equal(allowed.opened.agents, undefined);
  assert.ok(!allowed.words.includes("no longer hold") && !allowed.words.includes("Be brief."), allowed.words);

  // The script its hook runs changes: without them again, and told again what they say.
  put(folder, "tools/check.sh", "echo two");
  const changed = await turn();
  assert.deepEqual([changed.opened.op, changed.opened.agentId], ["resume", first.opened.agentId]);
  assert.deepEqual(changed.opened.sources, EVERY_SOURCE.slice(1));
  assert.ok(changed.words.includes("Be brief."), changed.words);
}));

test("Grok Build starts as always in a project with nothing of its own for it", { timeout: 60000 }, () => grokBuildIn({
  "AGENTS.md": "Be brief.",
  ".claude/settings.json": { hooks: hooks("date") },
}, async ({ turn }) => {
  const { opened, words } = await turn();
  assert.deepEqual(opened.sources, EVERY_SOURCE);
  assert.ok(!words.includes("Be brief."));
}));
