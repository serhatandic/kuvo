// The resident resolves a starter's root and admits only the named project's linked worktree. The
// conversations it starts, and the ones that start them, are a coding agent's (the scripted Antigravity,
// `acp.mjs`).
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { firstTold, isolatedEnv, readJSON, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { allowFixtureGit, git } from "./engine.mjs";
import { saveSettings } from "./settings-store.mjs";

const headers = { "x-kuvo-from": "app" };
const model = { providerID: "antigravity", id: "acp-test" };

/** A computer whose conversations run on its Antigravity, and what it reads of them. */
async function computerFor(t, name) {
  const { computer } = await bench(t, { agents: true });
  const here = await computer(name);
  const env = isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  let record;
  const tools = {
    here, env, home: here.home,
    async start() { record = await here.start().ready(); return record; },
    begin: given => request(record, "POST", "kuvo/sessions", { model, ...given }, headers),
    async header(id) {
      const read = await request(record, "GET", `kuvo/agents/api/session/${id}`, undefined, headers);
      assert.equal(read.status, 200, read.text);
      return read.json.data ?? read.json;
    },
    /** The first thing the agent heard in conversation `id` (it names its conversation in its words here). */
    heard: (words, why) => until(() => here.agents.prompts().find(text => text.includes(words)), why, 20000),
  };
  return tools;
}

function repository(env, project, file = "file") {
  write(path.join(project, file), "Fixture\n");
  git(env, project, "init", "-q");
  git(env, project, "add", file);
  git(env, project, "commit", "-qm", "Fixture");
}

// Pause a real checkout before the native conversation exists. The hook is external Git's
// actual post-checkout hook, released by the scenario (and bounded if the test process dies).
// Check the release file directly. A busy Mac can deliver directory events after the hook expires.
function checkoutGate(home, project, lifetime = 20000) {
  const gate = path.join(home, "checkout-gate");
  const marker = path.join(gate, "ready");
  const release = path.join(gate, "release");
  fs.mkdirSync(gate);
  const script = path.join(gate, "wait.cjs");
  write(script, `const fs = require("node:fs");
const marker = ${JSON.stringify(marker)}, release = ${JSON.stringify(release)};
const check = () => { if (fs.existsSync(release)) process.exit(0); };
setTimeout(() => process.exit(1), ${lifetime});
setInterval(check, 15);
fs.writeFileSync(marker, "");
check();
`);
  const quote = s => "'" + s.replaceAll("\\", "/").replaceAll("'", "'\\''") + "'";
  write(path.join(project, ".git", "hooks", "post-checkout"),
    `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(script)}\n`, { mode: 0o755 });
  return {
    reset: () => { for (const file of [marker, release]) fs.rmSync(file, { force: true }); },
    entered: () => until(() => fs.existsSync(marker), "Git to reach the checkout hook"),
    open: () => write(release, ""),
  };
}

test("a session started by a subagent is filed under the project of its linked worktree", { timeout: 60000 }, async t => {
  const { here, env, home, start, begin, header, heard } = await computerFor(t, "session-worktree");
  const project = path.join(home, "project");
  const tree = path.join(home, "linked");
  const other = path.join(home, "other");
  repository(env, project, "nested/file");
  fs.mkdirSync(other);
  git(env, project, "worktree", "add", "--quiet", "--detach", tree);
  write(path.join(home, "box", "projects.json"), JSON.stringify({ version: 1, projects: [{ directory: project, name: "Fixture" }] }));
  here.agents.seed("ses_lead", { directory: project, agent: "plan" });
  here.agents.seed("ses_child", { directory: project, parent: "ses_lead" });
  here.agents.seed("ses_engineRun", { directory: project, metadata: { kuvo: { engineFor: "ses_lead" } } });
  await start();
  const given = { title: "Worktree", project: "Fixture", startedBy: "ses_child" };
  const refused = await begin({ ...given, task: "Inspect this worktree", folder: other });
  assert.equal(refused.status, 400);
  assert.match(refused.json.message, /isn't in Fixture/);
  let turn = 0;
  for (const [folder, startedBy] of [[tree, "ses_lead"], [path.join(tree, "nested"), "ses_child"], [path.join(project, "nested"), "ses_engineRun"]]) {
    const task = `Inspect this worktree (${++turn})`;
    const accepted = await begin({ ...given, task, folder, startedBy });
    assert.equal(accepted.status, 200, accepted.text);
    assert.equal(accepted.json.project, "Fixture");
    const made = await header(accepted.json.session);
    assert.equal(fs.realpathSync(made.location.directory), fs.realpathSync(folder));
    assert.equal(made.agent, "build", "a session started by a Plan conversation still starts in Build");
    assert.equal(made.metadata.kuvo.startedBy, "ses_lead");
    assert.deepEqual(made.metadata.kuvo.filed, { folder: made.location.directory, project });
    assert.match(await heard(task, "Its task never reached its agent."), /ses_lead/);
  }
  assert.deepEqual(readJSON(path.join(home, "box/projects.json")).projects.map(row => row.directory), [project]);
});

test("a new worktree is recorded under its project before the conversation is returned", { timeout: 45000 }, async t => {
  const { env, home, start, begin, header } = await computerFor(t, "new-session-worktree");
  const project = path.join(home, "project");
  repository(env, project);
  write(path.join(home, "box", "projects.json"), JSON.stringify({ version: 1, projects: [{ directory: project, name: "Fixture" }] }));
  saveSettings(home, { branch_prefix: " -ada:/ " });
  await start();
  const response = await begin({ project: "Fixture", worktree: true, title: "New worktree", approval: "askFirst" });
  assert.equal(response.status, 200, response.text);
  const { session, folder } = response.json;
  assert.notEqual(folder, project);
  assert.match(git(env, folder, "symbolic-ref", "--short", "HEAD"), /^ada\//);
  assert.equal(fs.readFileSync(path.join(folder, "file"), "utf8"), "Fixture\n");
  assert.deepEqual((await header(session)).metadata.kuvo.filed, { folder, project });
  const stored = JSON.parse(fs.readFileSync(path.join(home, "box/worktrees.json"), "utf8"));
  assert.deepEqual(stored.worktrees.map(({ folder, project }) => ({ folder, project })), [{ folder, project }]);
});

test("a linked project subfolder starts the conversation in that subfolder of its new worktree", { timeout: 45000 }, async t => {
  const { env, home, start, begin, header } = await computerFor(t, "nested-linked-project");
  const repositoryAt = path.join(home, "repository");
  const sources = path.join(repositoryAt, "nested");
  const project = path.join(home, "project-link");
  write(path.join(sources, "notes.md"), "In this project's folder.");
  git(env, repositoryAt, "init", "-q");
  git(env, repositoryAt, "add", "nested/notes.md");
  git(env, repositoryAt, "commit", "-qm", "Fixture");
  fs.symlinkSync(sources, project, process.platform === "win32" ? "junction" : "dir");
  write(path.join(home, "box", "projects.json"), JSON.stringify({ projects: [{ directory: project, name: "Nested project" }] }));
  await start();
  const started = await begin({ project: "Nested project", worktree: true });
  assert.equal(started.status, 200, started.text);
  const { session, folder } = started.json;
  const [tree] = JSON.parse(fs.readFileSync(path.join(home, "box/worktrees.json"), "utf8")).worktrees;
  assert.equal(tree.project, project);
  assert.equal(path.resolve(folder), path.join(tree.root, "nested"));
  assert.equal(fs.readFileSync(path.join(folder, "notes.md"), "utf8"), "In this project's folder.");
  assert.equal((await header(session)).location.directory, folder);
});

test("a sibling project folder files both explicit and delegated starts under that project", { timeout: 45000 }, async t => {
  const { here, home, start, begin, header } = await computerFor(t, "session-sibling-folder");
  const project = path.join(home, "product");
  const site = path.join(home, "website");
  fs.mkdirSync(project);
  fs.mkdirSync(site);
  const settings = path.join(home, "box", "projects.json");
  write(settings, JSON.stringify({ projects: [{ directory: project, name: "Product", folders: [site] }] }));
  here.agents.seed("ses_sibling", { directory: site });
  await start();
  for (const fields of [{ project: "Product", folder: site }, { startedBy: "ses_sibling" }]) {
    const started = await begin({ task: "Check this folder.", title: "From the website", ...fields });
    assert.equal(started.status, 200, started.text);
    assert.equal(started.json.project, "Product");
    const made = await header(started.json.session);
    assert.equal(path.resolve(made.location.directory), site);
    assert.deepEqual(made.metadata.kuvo.filed, { folder: made.location.directory, project });
  }
  assert.deepEqual(JSON.parse(fs.readFileSync(settings, "utf8")).projects.map(row => row.directory), [project]);
});

test("a started session promises a finished notice only to the conversation that started it", { timeout: 45000 }, async t => {
  const { here, home, start, begin, header, heard } = await computerFor(t, "start-finished-notice");
  here.agents.seed("ses_noticeLead", { title: "Coordinator", directory: home });
  await start();
  const given = { title: "Review the release", folder: home, wake: "finished" };
  const work = await begin({ ...given, task: "Review the files.", startedBy: "ses_noticeLead" });
  assert.equal(work.status, 200, work.text);
  assert.deepEqual(work.json.wakes, ["finished"]);
  assert.deepEqual((await header(work.json.session)).metadata.kuvo.wake, ["finished"]);
  assert.match(await heard("Review the files.", "Its task never reached its agent."), /Your starter: your last reply reaches them/);

  const outside = await begin({ ...given, task: "Review the other files." });
  assert.equal(outside.status, 200, outside.text);
  assert.equal(outside.json.wakes, undefined);
  assert.ok(firstTold(await heard("Review the other files.", "Its task never reached its agent."), "Review the other files."));
});

test("a session started in a recorded worktree is told its worktree and branch", { timeout: 45000 }, async t => {
  const { home, start, begin, heard } = await computerFor(t, "worktree-instructions");
  const project = path.join(home, "project");
  const tree = path.join(home, "worktree");
  const branch = "kuvo/prepared";
  for (const folder of [project, tree]) fs.mkdirSync(folder, { recursive: true });
  write(path.join(home, "box", "worktrees.json"), JSON.stringify({ worktrees: [{ project, root: tree, folder: tree, branch }] }));
  await start();
  const made = await begin({ folder: tree, task: "Work in the tree." });
  assert.equal(made.status, 200, made.text);
  const told = await heard("Work in the tree.", "Its task never reached its agent.");
  assert.ok(told.includes(`You work in a git worktree of this project, on the branch ${branch}, so your changes stay apart from the user's own checkout at ${project} until they merge them. Make your changes here, not there.`), told);
  const plain = await begin({ folder: project, task: "Work in the project." });
  assert.equal(plain.status, 200, plain.text);
  assert.ok(firstTold(await heard("Work in the project.", "Its task never reached its agent."), "Work in the project."));
});

test("session Delete and Delete All confirm which worktrees and saved changes go with them", { timeout: 45000 }, async t => {
  const { here, env, home, start, begin } = await computerFor(t, "session-delete-worktrees");
  const project = path.join(home, "project");
  const live = path.join(home, "current-tree");
  const gone = path.join(home, "removed-tree");
  for (const folder of [project, live]) fs.mkdirSync(folder);
  git(env, live, "init", "-q");
  git(env, live, "commit", "--allow-empty", "-qm", "Fixture");
  write(path.join(home, "box", "worktrees.json"), JSON.stringify({
    worktrees: [{ root: live, folder: live, project, branch: "current" }],
    restorable: [{ root: gone, folder: gone, project, branch: "old", head: "fixture", snapshot: "saved-changes" }],
  }));
  here.agents.seed("ses_live", { title: "Keep the launch", directory: live });
  here.agents.seed("ses_goneTree", { title: "Earlier work", directory: gone, metadata: { "kuvo.archived": true } });
  here.agents.seed("ses_hiddenRun", { directory: live, metadata: { kuvo: { engineFor: "ses_live" } } });
  // (A side chat goes with its conversation: it keeps no worktree.)
  here.agents.seed("ses_side", { directory: live, metadata: { kuvo: { sideOf: "ses_live" } } });
  const record = await start();
  const confirm = async id => {
    const reply = await request(record, "GET", `kuvo/sessions/${id}/actions`, undefined, headers);
    assert.equal(reply.status, 200, reply.text);
    return reply.json.actions.find(row => row.id === "delete").confirm;
  };
  const clean = await confirm("ses_live");
  assert.deepEqual(clean, { title: "Delete “Keep the launch”?", message: "Its worktree is deleted too.", label: "Delete" });
  assert.equal((await confirm("ses_goneTree")).message, "The changes kept to restore its worktree are deleted too.");
  // What Git ignores is named too; not what a tool makes again.
  write(path.join(live, ".git", "info", "exclude"), ".env\nnotes/\nnode_modules/\n*.log\n*.pyc\n");
  for (const file of ["node_modules/left/index.js", "made.pyc"]) write(path.join(live, file), "Made\n");
  assert.deepEqual(await confirm("ses_live"), clean);
  for (const file of [".env", "notes/today.md"]) write(path.join(live, file), "Mine\n");
  assert.equal((await confirm("ses_live")).message, "Its worktree is deleted too, with files that aren’t in Git: “.env” and “notes”.");
  write(path.join(live, "draft.md"), "Hasn't been committed.");
  assert.equal((await confirm("ses_live")).message, "Its worktree is deleted too, with changes that weren’t committed and files that aren’t in Git: “.env” and “notes”.");
  for (const file of [".env", "notes"]) fs.rmSync(path.join(live, file), { recursive: true });
  assert.equal((await confirm("ses_live")).message, "Its worktree and changes that weren’t committed are deleted too.");
  write(path.join(live, "research.log"), "Mine\n");
  const stale = await request(record, "DELETE", "kuvo/sessions/ses_live", {
    was: { archived: false, updated: 1, confirm: clean },
  }, headers);
  assert.equal(stale.status, 409, stale.text);
  assert.ok(fs.existsSync(path.join(home, "agents/sessions/ses_live/session.json")));

  const both = await request(record, "POST", "kuvo/sessions/deletes",
    { sessions: ["ses_live", "ses_live", "ses_goneTree", "ses_hiddenRun", "ses_missing"] }, headers);
  assert.equal(both.status, 200, both.text);
  assert.deepEqual(both.json, {
    title: "Delete 3 sessions?",
    message: "Their messages and undo snapshots go too. The worktree they were in is deleted too, with changes that weren’t committed and files that aren’t in Git: “research.log”. The changes kept to restore their worktree go too. This can’t be undone.",
    label: "Delete",
  });
  // Each one as it was read too, where that's asked for: to send back, with the words its menu says,
  // and only those here counted.
  const each = await request(record, "POST", "kuvo/sessions/deletes",
    { sessions: ["ses_live", "ses_goneTree", "ses_missing"], each: true }, headers);
  assert.equal(each.status, 200, each.text);
  assert.equal(each.json.title, "Delete 2 sessions?");
  assert.deepEqual(Object.keys(each.json.each).sort(), ["ses_goneTree", "ses_live"]);
  assert.deepEqual(each.json.each.ses_live.was.confirm, await confirm("ses_live"));
  assert.deepEqual(each.json.each.ses_goneTree, {
    was: { archived: true, updated: 1, running: false, sides: {}, confirm: await confirm("ses_goneTree") }, used: 1, pinned: false,
  });
  assert.equal((await request(record, "POST", "kuvo/sessions/deletes", { sessions: [] }, headers)).status, 400);
  assert.equal((await request(record, "POST", "kuvo/sessions/deletes", { sessions: ["ses_missing", "ses_hiddenRun"] }, headers)).status, 404);
  // An older client's `was` has no side chats or work, and one some builds sent carried a queue
  // state: either is accepted when the rest matches.
  const { running: _running, sides: _sides, ...olderWas } = each.json.each.ses_goneTree.was;
  const removed = await request(record, "DELETE", "kuvo/sessions/ses_goneTree", { was: { ...olderWas, queue: "0".repeat(64) } }, headers);
  assert.equal(removed.status, 200, removed.text);
  assert.ok(!fs.existsSync(path.join(home, "agents/sessions/ses_goneTree/session.json")));

  // Another conversation open in the worktree keeps it.
  const extra = await begin({ folder: live, title: "Also here" });
  assert.equal(extra.status, 200, extra.text);
  await until(async () => (await confirm("ses_live")).message === "This can’t be undone.",
    "the still-open conversation to keep its worktree");
});

test("deleting a session whose worktree is put away names only what's nowhere else", { timeout: 45000 }, async t => {
  const { here, env, home, start } = await computerFor(t, "session-delete-put-away");
  const project = path.join(home, "project");
  fs.mkdirSync(project);
  repository(env, project);
  const said = (...args) => git(env, project, ...args).trim();
  const head = said("rev-parse", "HEAD"), same = `${head}^{tree}`;
  write(path.join(project, "file"), "Changed\n");
  const changed = said("stash", "create");
  git(env, project, "checkout", "-q", "--", "file");
  const commit = (tree, ...parents) => said("commit-tree", tree, ...parents.flatMap(parent => ["-p", parent]), "-m", "Kept");
  // As one is kept: the files, on the commit it was at, with what was staged beside it.
  const kept = (at, files, staged) => ({ head: at, snapshot: commit(files, at, commit(staged, at)) });
  const loose = commit(same, head);
  const cases = {
    clean: [kept(head, same, same), "This can’t be undone."],
    ignored: [kept(head, same, same), "The files kept to restore its worktree, which aren’t in Git, are deleted too: “.env”."],
    changed: [kept(head, `${changed}^{tree}`, same), "The changes kept to restore its worktree are deleted too."],
    mixed: [kept(head, `${changed}^{tree}`, same), "The changes kept to restore its worktree are deleted too, with files that aren’t in Git: “.env”."],
    staged: [kept(head, same, `${changed}^{tree}`), "The changes kept to restore its worktree are deleted too."],
    loose: [kept(loose, same, same), "Commits of its worktree that are on no branch are deleted too."],
    both: [kept(loose, `${changed}^{tree}`, same), "The changes kept to restore its worktree are deleted too, with commits that are on no branch."],
  };
  const restorable = Object.entries(cases).map(([name, [saved]]) => {
    const root = path.join(home, "trees", name);
    here.agents.seed(`ses_${name}`, { title: name, directory: root });
    return { root, folder: root, project, branch: name, id: `kept-${name}`, ...saved };
  });
  write(path.join(home, "box", "worktrees.json"), JSON.stringify({ formatVersion: 1, worktrees: [], restorable }));
  // (Also there: a file Git has, kept for how it was written.)
  for (const file of [".env", "file"]) write(path.join(home, "box/put-away/kept-ignored/files", file), "Mine\n");
  write(path.join(home, "box/put-away/kept-mixed/files/.env"), "Mine\n");
  const record = await start();
  for (const [name, [, message]] of Object.entries(cases)) {
    const reply = await request(record, "GET", `kuvo/sessions/ses_${name}/actions`, undefined, headers);
    assert.equal(reply.status, 200, reply.text);
    assert.equal(reply.json.actions.find(row => row.id === "delete").confirm.message, message, name);
  }
});

// The box's own store makes the worktree, so the boundary is a refused conversation (unknown
// provider) and a successfully kept one.
test("an interrupted start removes an unused worktree and keeps the one a conversation took", { timeout: 45000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const { home, engine, start, env: residentEnv } = await computer("failed-session-worktree");
  const project = path.join(home, "project");
  const env = isolatedEnv(path.dirname(home));
  allowFixtureGit(env, residentEnv);
  write(path.join(project, "file"), "Fixture\n");
  git(env, project, "init", "-q");
  git(env, project, "add", "file");
  git(env, project, "commit", "-qm", "Fixture");
  write(path.join(home, "box", "projects.json"), JSON.stringify({ version: 1, projects: [{ directory: project, name: "Fixture" }] }));
  const checkoutParent = path.join(home, "checkouts");
  saveSettings(home, { worktree: { directory: checkoutParent } });
  const record = await start().ready();
  const given = { project: "Fixture", worktree: true, title: "Interrupted start" };

  engine.failStart = "before";
  const refused = await request(record, "POST", "kuvo/sessions", { ...given,
    model: { providerID: "missing/provider-fixture", id: "missing" },
  });
  assert.equal(refused.status, 502, refused.text);
  assert.equal(git(env, project, "branch", "--list", "kuvo/*"), "");
  const stored = () => JSON.parse(fs.readFileSync(path.join(home, "box/worktrees.json"), "utf8"));
  assert.deepEqual(stored().worktrees, []);
  assert.deepEqual(stored().restorable, []);
  assert.equal(git(env, project, "worktree", "list", "--porcelain").split("\n").filter(line => line.startsWith("worktree ")).length, 1);

  assert.deepEqual(fs.readdirSync(checkoutParent), []);
  const kept = await request(record, "POST", "kuvo/sessions", { ...given, model });
  assert.equal(kept.status, 200, kept.text);
  assert.equal(fs.readFileSync(path.join(kept.json.folder, "file"), "utf8"), "Fixture\n");
  assert.equal(stored().worktrees[0].folder, kept.json.folder);
  assert.equal(engine.asked.some(row => row.path === "/api/worktree"), false);
});

test("a cancelled client leaves a worktree only if it created its conversation", { timeout: 45000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const { home, engine, start, env: residentEnv } = await computer("cancelled-worktree-start");
  const project = path.join(home, "project");
  const env = isolatedEnv(path.dirname(home));
  allowFixtureGit(env, residentEnv);
  write(path.join(project, "file"), "Fixture\n");
  git(env, project, "init", "-q");
  git(env, project, "add", "file");
  git(env, project, "commit", "-qm", "Fixture");
  write(path.join(home, "box/projects.json"), JSON.stringify({ projects: [{ directory: project, name: "Fixture" }] }));
  const checkoutParent = path.join(home, "checkouts");
  saveSettings(home, { worktree: { directory: checkoutParent } });
  const record = await start().ready();
  const given = { project: "Fixture", worktree: true, title: "Cancelled start" };
  const stored = path.join(home, "box", "worktrees.json");
  const gate = checkoutGate(home, project);
  const make = async selected => {
    gate.reset();
    const client = new AbortController();
    const replied = assert.rejects(request(record, "POST", "kuvo/sessions", { ...given, model: selected }, {},
      AbortSignal.any([client.signal, AbortSignal.timeout(20000)])), { name: "AbortError" });
    try {
      await gate.entered();
      client.abort();
      await replied;
    } finally {
      client.abort();
      gate.open();
      await replied;
    }
  };
  await make({ providerID: "missing/provider-fixture", id: "missing" });
  await until(() => fs.existsSync(stored) && readJSON(stored).worktrees.length === 0
    && fs.existsSync(checkoutParent) && fs.readdirSync(checkoutParent).length === 0,
    "the unused worktree and its record to be removed");
  assert.equal(git(env, project, "branch", "--list", "kuvo/*"), "");
  assert.equal(git(env, project, "worktree", "list", "--porcelain").split("\n").filter(line => line.startsWith("worktree ")).length, 1);
  assert.deepEqual(fs.readdirSync(checkoutParent), []);
  await make(model);
  const folder = await until(() => {
    const tree = readJSON(stored).worktrees[0];
    const sessionFolder = path.join(home, "agents", "sessions");
    if (!fs.existsSync(sessionFolder)) return false;
    const sessions = fs.readdirSync(sessionFolder);
    return tree && sessions.some(id => {
      const file = path.join(home, "agents", "sessions", id, "session.json");
      return fs.existsSync(file) && readJSON(file).location?.directory === tree.folder;
    }) && tree.folder;
  }, "the worktree with a conversation to be retained");
  assert.equal(fs.readFileSync(path.join(folder, "file"), "utf8"), "Fixture\n");
  assert.equal(engine.asked.some(row => row.path === "/api/worktree"), false);
});

test("a new worktree from a folder in a project is made whatever model is named; with the project named too, a folder apart from it is refused", { timeout: 60000 }, async t => {
  const { env, home, start, begin } = await computerFor(t, "worktree-folder-given");
  const project = path.join(home, "project");
  repository(env, project, "nested/file");
  write(path.join(home, "box", "projects.json"), JSON.stringify({ version: 1, projects: [{ directory: project, name: "Fixture" }] }));
  await start();
  const nested = path.join(project, "nested");
  // Its folder alone (the model named, as every start names one): the worktree is made from the
  // project that holds it.
  const made = await begin({ folder: nested, worktree: true, title: "From a folder" });
  assert.equal(made.status, 200, made.text);
  assert.notEqual(fs.realpathSync(made.json.folder), fs.realpathSync(nested));
  assert.equal(JSON.parse(fs.readFileSync(path.join(home, "box/worktrees.json"), "utf8")).worktrees.length, 1);
  // The project named and a folder in it besides: one or the other.
  const both = await begin({ project: "Fixture", folder: nested, worktree: true, title: "Both" });
  assert.equal(both.status, 400, both.text);
  assert.match(both.json.message, /Give a folder or worktree: true, not both/);
});

test("a cancelled start_session tool keeps its conversation in one checkout and answers the same call once", {
  timeout: 100000,
}, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("cancelled-tool-checkout");
  const env = isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project = path.join(here.home, "project");
  repository(env, project);
  write(path.join(here.home, "box", "projects.json"), JSON.stringify({ projects: [{ directory: project, name: "Fixture" }] }));
  here.agents.seed("ses_checkoutLead", { directory: project, title: "Lead" });
  const record = await here.start().ready();
  // Git must outlive the 35 seconds a duplicate can wait for the first call.
  const gate = checkoutGate(here.home, project, 60000);
  const given = { name: "start_session", session: "ses_checkoutLead", operation: "start-checkout",
    arguments: { project: "Fixture", worktree: true, title: "Checkout child", task: "Inspect the new checkout." } };
  const client = new AbortController();
  const cut = assert.rejects(request(record, "POST", "kuvo/agent-tools", given, headers,
    AbortSignal.any([client.signal, AbortSignal.timeout(20000)])), { name: "AbortError" });
  let joined;
  try {
    await gate.entered();
    client.abort();
    await cut;
    // A repeat arriving while Git is held must not begin a second checkout.
    const busy = await request(record, "POST", "kuvo/agent-tools", given, headers, 45000);
    assert.equal(busy.status, 503, busy.text);
    assert.equal(busy.json.retryToolCall, true, busy.text);
    assert.ok(!here.agents.prompts().some(text => text.includes(given.arguments.task)));
    // Another repeat joins the outstanding call. Unrelated requests can still be answered.
    joined = request(record, "POST", "kuvo/agent-tools", given, headers);
    const info = await request(record, "GET", "kuvo/info", undefined, headers);
    assert.equal(info.status, 200, info.text);
  } finally {
    client.abort();
    gate.open();
    await cut;
  }
  const answer = await joined;
  assert.equal(answer.status, 200, answer.text);
  await until(() => here.agents.prompts().some(text => text.includes(given.arguments.task)), "the cancelled tool's task to reach its agent", 20000);
  const again = await request(record, "POST", "kuvo/agent-tools", given, headers, 30000);
  assert.equal(again.status, 200, again.text);
  assert.equal(again.json.isError, false, again.text);
  assert.deepEqual(again.json, answer.json);
  const store = path.join(here.home, "agents", "sessions");
  const children = fs.readdirSync(store).flatMap(id => {
    const file = path.join(store, id, "session.json");
    if (!fs.existsSync(file)) return [];
    const row = readJSON(file);
    return row.title === given.arguments.title ? [row] : [];
  });
  assert.equal(children.length, 1);
  assert.ok(again.json.text.includes(children[0].id), again.text);
  const kept = readJSON(path.join(here.home, "box", "worktrees.json")).worktrees;
  assert.equal(kept.length, 1);
  assert.equal(kept[0].folder, children[0].location.directory);
  assert.equal(fs.readFileSync(path.join(kept[0].folder, "file"), "utf8"), "Fixture\n");
  assert.equal(here.agents.prompts().filter(text => text.includes(given.arguments.task)).length, 1);
  assert.equal(here.engine.asked.some(row => row.path === "/api/worktree"), false);
});
