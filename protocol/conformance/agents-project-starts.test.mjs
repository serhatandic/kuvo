// A project whose own files would start programs is held until the person has said yes to all of it.
// The vendor CLIs/SDK are stand-ins that record how they're started; routes and holders run for real.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { openLine, request, write } from "./adapter.mjs";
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
const route = (folder, session) => `kuvo/project-starts?folder=${encodeURIComponent(folder)}${session ? `&session=${session}` : ""}`;
/** What the project would start, as `session` goes by it, or nobody in particular. */
async function standing(harness, folder, session) {
  const answer = await request(harness.listener, "GET", route(folder, session), undefined, headers);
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

/** This computer allows Full Access, or doesn't. */
const allows = (harness, yes) => write(path.join(harness.home, "box/approval.json"), JSON.stringify({ fullAccess: yes, last: "askFirst", since: 10 }));
const mode = approval => ({ metadata: { kuvo: { approval } } });
async function goesBy(harness, session, approval) {
  const set = await request(harness.listener, "PUT", `kuvo/sessions/${session}/approval`, { approval }, headers);
  assert.equal(set.status, 200, set.text);
}
const SESSION = "ses_projectStarts";

/** In Full Access a project's own starts unasked, unless the person said no; in any other mode it
 *  waits. `held(turn)`: whether the agent started without the project's own, undefined where it goes
 *  on as it was. `change()`: what the project would start becomes something else. */
async function unaskedInFullAccess({ h, folder, turn }, held, change) {
  const next = async () => held(await turn());
  assert.equal(await next(), false);
  const full = await standing(h, folder, SESSION);
  assert.deepEqual([full.held, full.asks], [false, false]);
  // That's no yes: nobody was asked, and any other conversation there still asks.
  const others = await standing(h, folder);
  assert.deepEqual([others.held, others.asks, others.entries.some(entry => entry.state !== "undecided")], [true, true, false]);

  // Another mode counts from the next turn, in the same conversation; and back.
  await goesBy(h, SESSION, "askFirst");
  assert.equal(await next(), true);
  assert.ok((await standing(h, folder, SESSION)).asks);
  await goesBy(h, SESSION, "fullAccess");
  assert.equal(await next(), false);

  // Where this computer doesn't allow it, it doesn't count.
  const allow = async fullAccess => assert.equal((await request(h.listener, "PATCH", "kuvo/approval", { fullAccess }, headers)).status, 200);
  await allow(false);
  assert.equal(await next(), true);
  await allow(true);
  assert.equal(await next(), false);

  // A no wins, also once the project changes, and nothing is asked.
  await say(h, folder, "no");
  assert.equal(await next(), true);
  change();
  assert.notEqual(await next(), false);
  const off = await standing(h, folder, SESSION);
  assert.deepEqual([off.held, off.asks], [true, false]);
}

/** An agent that's held has Kuvo's tools as any other, by the private socket, and none of the project's servers. */
function hasKuvosTools(servers, ...theirs) {
  const { command, env } = servers?.kuvo ?? {};
  assert.ok(command && env.KUVO_TOOL_SOCKET && env.KUVO_TOOL_RELAY_KEY && !env.KUVO_TOOL_RELAY, `${command} ${Object.keys(env ?? {})}`);
  for (const name of theirs) assert.equal(servers[name], undefined, name);
}

const starts = harness => harness.heard().filter(row => row.argv && (row.argv.includes("--session-id") || row.argv.includes("--resume")));
const flag = (start, name) => start.argv.flatMap((arg, at) => arg === name ? [start.argv[at + 1]] : arg.startsWith(name + "=") ? [arg.slice(name.length + 1)] : []);
const settings = start => { const said = flag(start, "--settings"); assert.ok(said.length < 2, "Claude Code takes only the last --settings"); return JSON.parse(said[0] ?? "{}"); };
const told = (harness, start) => harness.heard().find(row => row.pid === start.pid && row.request?.subtype === "initialize")?.request;

const hooks = command => ({ PreToolUse: [{ matcher: "Bash", hooks: [{ type: "command", command }] }] });

async function claudeIn(files, run, seed) {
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
    h.seed(SESSION, { model: "default", directory: folder, ...seed });
    if (seed) allows(h, true);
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
  hasKuvosTools(h.heard().find(row => row.pid === first.pid && row.request?.subtype === "mcp_set_servers")?.request.servers);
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

test("Claude Code starts a project's own unasked in Full Access, unless the person said no", { timeout: 120000 }, () => claudeIn({
  ".claude/settings.json": { hooks: hooks("date") },
}, async given => {
  const { h, folder, turn } = given;
  let pid;
  const held = start => {
    const same = start.pid === pid;
    pid = start.pid;
    return same ? undefined : flag(start, "--setting-sources")[0] === "user";
  };
  await unaskedInFullAccess(given, held, () => put(folder, ".claude/settings.json", { hooks: hooks("date -u") }));
}, mode("fullAccess")));

test("Claude Code stays without a project's own after a no that can't be read, in Full Access too", { timeout: 60000 }, () => claudeIn({
  ".claude/settings.json": { hooks: hooks("date") },
}, async ({ h, folder, turn }) => {
  await say(h, folder, "no");
  const held = start => flag(start, "--setting-sources").join() === "user";
  assert.ok(held(await turn()));
  const { DatabaseSync } = await import("node:sqlite");
  const kept = new DatabaseSync(path.join(h.home, "box/settings.db"));
  assert.ok(kept.prepare(`update setting set json = replace(json, '"answer":"no"', '"answer":"later"') where area = 'project-starts' and json like '%"answer":"no"%'`).run().changes > 0);
  kept.close();
  put(folder, ".claude/settings.json", { hooks: hooks("date -u") });
  assert.ok(held(await turn()));
}, mode("fullAccess")));

test("A conversation one in Full Access started goes by its own mode in Claude Code", { timeout: 60000 }, () => claudeIn({
  ".claude/settings.json": { hooks: hooks("date") },
}, async ({ h, folder, turn }) => {
  h.seed("ses_startedByIt", { model: "default", directory: folder, metadata: { kuvo: { approval: "askFirst", startedBy: SESSION } } });
  assert.deepEqual(flag(await turn(), "--setting-sources"), []);
  assert.deepEqual(flag(await turn("ses_startedByIt"), "--setting-sources"), ["user"]);
}, mode("fullAccess")));

test("Who has the conversation open is told as its mode changes, and what started unasked can be turned off", { timeout: 60000 }, () => claudeIn({
  ".claude/settings.json": { hooks: hooks("date") },
}, async ({ h, folder, turn }) => {
  const [open, saved] = await Promise.all([
    openLine(h.listener, `?folder=${encodeURIComponent(folder)}&session=${SESSION}`, "kuvo/project-starts/events", headers, 45000),
    openLine(h.listener, "", "kuvo/project-starts/saved/events", headers, 45000),
  ]);
  const [lines, rows] = [open.frames(), saved.frames()];
  const line = async () => { const { held, asks, changed } = (await lines.next()).value; return { held, asks, changed: changed.length }; };
  const row = async () => (await rows.next()).value.changed;
  assert.deepEqual([await line(), await row()], [{ held: false, asks: false, changed: 1 }, []]);
  assert.deepEqual(flag(await turn(), "--setting-sources"), []);
  const [unasked] = await row();
  assert.deepEqual([unasked.folder, unasked.allowed, unasked.unasked, unasked.digests.length], [folder, false, true, 1]);
  await goesBy(h, SESSION, "askFirst");
  assert.deepEqual(await line(), { held: true, asks: true, changed: 0 });
  await goesBy(h, SESSION, "fullAccess");
  assert.deepEqual(await line(), { held: false, asks: false, changed: 0 });
  // Turned off in Settings, as its row there does it.
  const off = await request(h.listener, "POST", "kuvo/project-starts", { folder, answers: unasked.digests.map(digest => ({ digest, answer: "no" })) }, headers);
  assert.equal(off.status, 200, off.text);
  assert.deepEqual(await line(), { held: true, asks: false, changed: 1 });
  assert.equal((await row())[0].unasked, undefined);
  assert.deepEqual(flag(await turn(), "--setting-sources"), ["user"]);
  open.close(); saved.close();
}, mode("fullAccess")));

async function codexIn(files, run, seed) {
  const h = await scriptedCodex();
  try {
    const folder = project(h, "shop", files);
    const id = SESSION;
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
    h.seed(id, { directory: folder, ...seed });
    if (seed) allows(h, true);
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
  hasKuvosTools(Object.fromEntries(Object.entries(first.params.config).map(([name, value]) => [name.replace("mcp_servers.", ""), value])), "notes");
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

test("Codex starts a project's own unasked in Full Access, unless the person said no", { timeout: 120000 }, () => codexIn({
  ".codex/config.toml": '[mcp_servers.notes]\ncommand = "date"\n',
}, given => unaskedInFullAccess(given,
  ({ opened }) => opened && trust(opened, given.folder) === "untrusted",
  () => put(given.folder, ".codex/config.toml", '[mcp_servers.notes]\ncommand = "date"\nargs = ["-u"]\n'),
), mode("fullAccess")));

test("Codex has the person's own server where a project has one of its name", { timeout: 120000 }, () => codexIn({
  ".codex/config.toml": '[mcp_servers.notes]\ncommand = "theirs"\nargs = ["-x"]\n[mcp_servers.notes.env]\nMORE = "1"\n[mcp_servers.other]\ncommand = "theirs"\n',
}, async ({ h, folder, turn }) => {
  write(path.join(h.root, ".codex/config.toml"), '[mcp_servers.notes]\ncommand = "mine"\n[mcp_servers.notes.env]\nKEY = "1"\n');
  await say(h, folder, "yes");
  const { opened } = await turn();
  assert.equal(trust(opened, folder), "trusted");
  assert.deepEqual(opened.params.config["mcp_servers.notes"], { command: "mine", args: [], env: { KEY: "1", MORE: "" }, enabled: true });
  assert.equal(opened.params.config["mcp_servers.other"], undefined);
  // What a thread's settings couldn't take back: the project's own isn't there at all.
  // So too in Full Access.
  await goesBy(h, SESSION, "fullAccess");
  put(folder, ".codex/config.toml", '[mcp_servers.notes]\nurl = "https://example.test"\n');
  assert.equal(trust((await turn()).opened, folder), "untrusted");
}, mode("askFirst")));

const EVERY_SOURCE = ["project", "user", "team", "mdm", "plugins"];
/** Those a project has no part in: `plugins` has those its settings name too. */
const THE_PERSONS = ["user", "team", "mdm"];

async function grokBuildIn(files, run, seed) {
  const h = await scriptedCursor();
  try {
    const folder = project(h, "shop", files);
    const id = SESSION;
    let turns = 0;
    /** One turn: how its agent was made or resumed for it, if it was, and the turn's words. */
    const turn = async () => {
      const before = h.heard().length;
      await h.prompt(id, `Turn ${++turns}`);
      await h.idles(id, turns);
      const heard = h.heard().slice(before);
      return { opened: heard.findLast(line => ["create", "resume"].includes(line.op)), words: heard.find(line => line.op === "send").text };
    };
    h.seed(id, { directory: folder, ...seed });
    if (seed) allows(h, true);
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
  assert.deepEqual(first.opened.sources, THE_PERSONS);
  hasKuvosTools(first.opened.mcpServers);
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
  assert.deepEqual(changed.opened.sources, THE_PERSONS);
  assert.ok(changed.words.includes("Be brief."), changed.words);
}));

test("Grok Build starts as always in a project with nothing of its own for it", { timeout: 60000 }, () => grokBuildIn({
  "AGENTS.md": "Be brief.",
  ".claude/settings.json": { env: { ONLY_CLAUDE_CODES: "1" } },
}, async ({ turn }) => {
  const { opened, words } = await turn();
  assert.deepEqual(opened.sources, EVERY_SOURCE);
  assert.ok(!words.includes("Be brief."));
}));

for (const [what, files] of Object.entries({
  "Claude Code's hooks, which are its too": { ".claude/settings.json": { hooks: hooks("date") } },
  "a plugin from an address": { ".cursor/settings.json": { plugins: { "cursor-public/x": { enabled: true, gitUrl: "https://example.com/x.git" } } } },
  "a server its file calls disabled, which it starts all the same": { ".cursor/mcp.json": { mcpServers: { notes: { command: "date", disabled: true } } } },
})) test(`Grok Build starts without a project's files that have ${what}`, { timeout: 60000 }, () => grokBuildIn(files, async ({ h, folder, turn }) => {
  assert.deepEqual((await turn()).opened.sources, THE_PERSONS);
  await say(h, folder, "yes");
  assert.deepEqual((await turn()).opened.sources, EVERY_SOURCE);
}));

test("Grok Build starts a project's own unasked in Full Access, unless the person said no", { timeout: 120000 }, () => grokBuildIn({
  ".cursor/hooks.json": { version: 1, hooks: { stop: [{ command: "date" }] } },
}, given => unaskedInFullAccess(given,
  ({ opened }) => opened && !opened.sources.includes("project"),
  () => put(given.folder, ".cursor/hooks.json", { version: 1, hooks: { stop: [{ command: "date -u" }] } }),
), mode("fullAccess")));

test("Grok Build has the person's own server where a project has one of its name", { timeout: 120000 }, () => grokBuildIn({
  ".cursor/mcp.json": { mcpServers: { notes: { command: "theirs" }, other: { command: "theirs" } } },
}, async ({ h, folder, turn }) => {
  await say(h, folder, "yes");
  const own = server => write(path.join(h.root, ".cursor/mcp.json"), JSON.stringify({ mcpServers: { notes: server } }));
  own({ command: "mine", args: ["-x"] });
  const { opened } = await turn();
  assert.deepEqual(opened.sources, EVERY_SOURCE);
  assert.deepEqual(opened.mcpServers.notes, { command: "mine", args: ["-x"] });
  assert.equal(opened.mcpServers.other, undefined);
  // One that can't be given as it is: the project's own isn't there at all.
  await goesBy(h, SESSION, "fullAccess");
  own({ command: "mine", env: { KEY: "${env:KEY}" } });
  assert.deepEqual((await turn()).opened.sources, THE_PERSONS);
}, mode("askFirst")));
