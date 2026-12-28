// Projects are made only on purpose: a session belongs to the project that holds its folder (a
// worktree's by its repository), a folder no project holds is a chat's, make_project adds an
// existing folder as it is, and the projects starting sessions once added for folders now gone
// are taken off once.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, openLine, request, until, write } from "./adapter.mjs";
import { seedCodexSession } from "./codex.mjs";
import { bench } from "./bench.mjs";
import { allowFixtureGit, git } from "./engine.mjs";

const desktop = { "x-kuvo-from": "app" };
const model = { providerID: "antigravity", id: "acp-test" };

/** A computer whose coding agents are the Antigravity stand-in, its folders beside its home. */
async function computer(t, name) {
  const { computer } = await bench(t, { agents: true });
  const here = await computer(name);
  const beside = path.dirname(here.home);
  const env = { ...here.env, GIT_CONFIG_GLOBAL: path.join(beside, "no-git-config"), GIT_CONFIG_NOSYSTEM: "1" };
  write(env.GIT_CONFIG_GLOBAL, "");
  allowFixtureGit(env, here.env);
  const repository = folder => {
    fs.mkdirSync(folder, { recursive: true });
    git(env, folder, "-c", "init.defaultBranch=main", "init", "-q");
    fs.writeFileSync(path.join(folder, "a.txt"), "a");
    git(env, folder, "add", ".");
    git(env, folder, "-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-qm", "first");
    return folder;
  };
  const worktree = (repo, folder) => {
    git(env, repo, "worktree", "add", "-q", folder);
    return fs.realpathSync(folder);
  };
  const projects = list => write(path.join(here.home, "box", "projects.json"), JSON.stringify({ version: 1, projects: list }));
  return { here, env, beside, repository, worktree, projects };
}

const kept = async record => (await request(record, "GET", "kuvo/projects", undefined, desktop)).json.projects;

/** The session list once it has session `id`. */
const listed = (record, id) => until(async () => {
  const read = await request(record, "GET", "kuvo/sessions/list", undefined, desktop);
  return read.json?.sessions?.[id] && read.json;
}, `${id} was never listed`, 20000, 100);

async function start(record, folder) {
  const started = await request(record, "POST", "kuvo/sessions", { folder, title: "Work", approval: "askFirst", model }, desktop);
  assert.equal(started.status, 200, started.text);
  return started.json;
}

test("a session started in a folder no project holds is a chat in that folder, and makes no project", { timeout: 60000 }, async t => {
  const { here, beside, projects } = await computer(t, "plain-folder");
  const app = path.join(beside, "app");
  fs.mkdirSync(app);
  projects([{ directory: app, folders: [] }]);
  const plain = path.join(beside, "plain");
  fs.mkdirSync(plain);
  const record = await here.start().ready();
  const started = await start(record, plain);
  assert.equal(started.project, null);
  assert.equal(started.folder, plain);
  const list = await listed(record, started.session);
  const facts = list.sessions[started.session];
  assert.equal(facts.kind, "chat");
  assert.equal(facts.directory, plain);
  assert.equal(facts.project, undefined);
  assert.equal(list.projects[plain], undefined, "no project shows for the folder");
  assert.deepEqual((await kept(record)).map(each => each.directory), [app], "no project was made");
});

test("a session in a worktree of a project is that project's, wherever the worktree sits", { timeout: 60000 }, async t => {
  const { here, beside, repository, worktree, projects } = await computer(t, "project-worktree");
  const app = repository(path.join(beside, "app"));
  // (Another project's folder, longer named, that the worktree happens to sit in.)
  const other = path.join(beside, "a-much-longer-project-folder");
  fs.mkdirSync(other);
  projects([{ directory: app, name: "App", folders: [] }, { directory: other, folders: [] }]);
  const tree = worktree(app, path.join(other, ".trees", "app-try"));
  const record = await here.start().ready();
  const started = await start(record, tree);
  assert.equal(started.project, "App");
  const facts = (await listed(record, started.session)).sessions[started.session];
  assert.deepEqual([facts.kind, facts.project], ["project", app]);
});

test("a worktree of a repository no project holds is a chat, not the project whose folder it sits in", { timeout: 60000 }, async t => {
  const { here, beside, repository, worktree, projects } = await computer(t, "loose-worktree");
  const library = repository(path.join(beside, "library"));
  const app = path.join(beside, "app");
  fs.mkdirSync(app);
  projects([{ directory: app, name: "App", folders: [] }]);
  const tree = worktree(library, path.join(app, ".trees", "library-try"));
  const record = await here.start().ready();
  const started = await start(record, tree);
  assert.equal(started.project, null);
  const facts = (await listed(record, started.session)).sessions[started.session];
  assert.deepEqual([facts.kind, facts.project, facts.directory], ["chat", undefined, tree]);
  assert.deepEqual((await kept(record)).map(each => each.directory), [app]);
});

// The action and folder stay Kuvo's words. The reason belongs only to the ask, including when
// the person reads it on another computer. A previous release can read the ask or make it.
for (const older of process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN ? ["neither", "reader", "asker"] : ["neither"]) {
  test(`make_project gives the other computer the reason separately (older: ${older})`, { timeout: 60000 }, async t => {
    const { computer, leases } = await bench(t);
    const main = await computer("Main");
    const lab = await computer("Lab", boxBinary(older === "neither" ? undefined : process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN));
    const [reader, asker] = older === "reader" ? [lab, main] : [main, lab];
    const session = "ses_project";
    if (asker === main) seedCodexSession(main.home, session);
    const here = await main.start().ready();
    const primary = main.connect(here);
    const setup = (await primary("GET", "kuvo/setup")).json.setup;
    const invite = await primary("POST", "kuvo/computers/add/code", {}, desktop);
    assert.equal(invite.status, 201, invite.text);
    await until(() => leases.leaseFor(setup), "Main must own its lease");
    // Only the development installer understands the fixture's invitation.
    const joined = await lab.join(invite.json.code, { joinWith: boxBinary() });
    assert.equal(joined.code, 0, joined.log);
    if (asker === lab) seedCodexSession(lab.home, session);
    const there = await lab.start().ready();
    const listener = reader === main ? here : there;
    const read = reader.connect(listener);
    const local = asker.connect(asker === main ? here : there);
    const key = (await local("GET", "kuvo/setup")).json.you.key;
    const route = `kuvo/peer-session/${key}/${session}/asks`;
    await until(async () => (await read("GET", route, undefined, desktop)).status === 200, "The chat must be reachable");
    const events = await openLine(listener, "", route + "/events", desktop, 45000);
    t.after(() => events.close());
    const stream = events.frames();
    assert.deepEqual((await stream.next()).value.asks, []);
    const reason = older === "asker" ? {} : { why: "Check the import.\nKeep the original safe." };
    const result = await local("POST", "kuvo/agent-tools", { name: "make_project", arguments: { name: "Tide Pool", ...reason }, session });
    assert.equal(result.json.isError, false, result.text);
    const [card] = (await stream.next()).value.asks;
    assert.match(card.title, /Tide Pool/);
    assert.equal(card.shown.line, card.message);
    assert.deepEqual(card.choices.map(choice => choice.answer), ["once", "reject"]);
    if (older === "asker") {
      assert.equal(card.shown.why, undefined);
    } else {
      assert.equal(card.shown.why, "Check the import. Keep the original safe.");
      assert.equal(JSON.stringify(card).split(card.shown.why).length, 2);
    }
  });
}

test("make_project adds an existing folder as it is, nothing made in it", { timeout: 60000 }, async t => {
  const { here, env, beside, repository } = await computer(t, "existing-folder");
  const garden = path.join(beside, "garden");
  write(path.join(garden, "notes.md"), "mine\n");
  const repo = repository(path.join(beside, "harbor"));
  const record = await here.start().ready();
  const added = await request(record, "POST", "kuvo/projects/new", { name: "Garden", folder: garden }, desktop);
  assert.equal(added.status, 201, added.text);
  assert.equal(added.json.project.directory, garden);
  assert.equal(added.json.project.name, "Garden");
  assert.match(added.json.text, /^Added Garden, the folder at .*garden as it is, on .*\. It's in the sidebar; start sessions in it with start_session \(project: "Garden"\)\.$/);
  assert.deepEqual(fs.readdirSync(garden), ["notes.md"], "nothing made in it, no git");
  assert.equal(fs.readFileSync(path.join(garden, "notes.md"), "utf8"), "mine\n");
  // A repository already there: added, its history as it was.
  const before = git(env, repo, "rev-parse", "HEAD");
  const harbor = await request(record, "POST", "kuvo/projects/new", { name: "harbor", folder: repo }, desktop);
  assert.equal(harbor.status, 201, harbor.text);
  assert.equal(git(env, repo, "rev-parse", "HEAD"), before);
  assert.deepEqual((await kept(record)).map(each => each.directory), [repo, garden]);
  // Cloning into a folder with files in it still won't do.
  const pond = path.join(beside, "pond");
  write(path.join(pond, "notes.md"), "mine\n");
  const clone = await request(record, "POST", "kuvo/projects/new", { name: "Pond", folder: pond, clone: "https://example.com/pond.git" }, desktop);
  assert.equal(clone.status, 409, clone.text);
  assert.match(clone.json.message, /with files in it\. Leave out clone to add it as it is\./);
});

test("projects sessions' starts added for folders now gone are taken off once; the rest are kept", { timeout: 90000 }, async t => {
  const { here, beside, projects } = await computer(t, "tidy-once");
  const temp = path.join(here.home, "tmp", "sol");
  const at = name => path.join(beside, name);
  for (const folder of [at("still-here"), path.join(temp, "webcopy")]) fs.mkdirSync(folder, { recursive: true });
  const before = [
    { directory: at("gone-plain"), folders: [], addedByBox: true },
    { directory: path.join(temp, "rs41"), folders: [], addedByBox: true },
    { directory: path.join(here.home, "tmp", "opencode", "ios-demo"), folders: [] },
    { directory: path.join(temp, "webcopy"), folders: [], addedByBox: true },
    { directory: at("still-here"), folders: [], addedByBox: true },
    { directory: at("named"), name: "Mine", folders: [], addedByBox: true },
    { directory: at("made"), folders: [], addedByBox: true, madeBy: { bot: "bot_a", name: "Ada", at: 5 } },
    { directory: at("with-folders"), folders: [at("web")], addedByBox: true },
    { directory: at("added-by-you"), folders: [] },
    { directory: at("removed"), folders: [], addedByBox: true, removed: true },
  ];
  projects(before);
  // A session in one taken off, as it was: open, titled, at its time.
  here.agents.seed("ses_leftover", { directory: at("gone-plain"), title: "Old work", updated: 4242 });
  const first = here.start();
  let record = await first.ready();
  const gone = [at("gone-plain"), path.join(temp, "rs41"), path.join(here.home, "tmp", "opencode", "ios-demo")];
  assert.deepEqual((await kept(record)).map(each => each.directory), before.map(each => each.directory).filter(folder => !gone.includes(folder)));
  const facts = (await listed(record, "ses_leftover")).sessions.ses_leftover;
  assert.deepEqual([facts.kind, facts.project, facts.title, facts.archived, facts.directory], ["chat", undefined, "Old work", undefined, at("gone-plain")]);
  // Once: one added after isn't taken off on the next start.
  await first.stop();
  const file = path.join(here.home, "box", "projects.json");
  const late = { directory: at("gone-later"), folders: [], addedByBox: true };
  projects([...JSON.parse(fs.readFileSync(file, "utf8")).projects, late]);
  record = await here.start().ready();
  assert.ok((await kept(record)).some(each => each.directory === late.directory), "the tidy ran once");
});

test("an unreadable project list is kept until it is restored", async t => {
  const { here, beside, projects } = await computer(t, "damaged-projects");
  const folder = path.join(beside, "mine");
  const record = await here.start().ready();
  const file = path.join(here.home, "box", "projects.json");
  const route = "kuvo/projects?directory=" + encodeURIComponent(folder);
  for (const damaged of ['{"version":1,"projects":[', '{"version":1,"projects":null}',
    JSON.stringify({ version: 1, projects: [{ directory: folder }, { directory: "relative" }] })]) {
    write(file, damaged);
    const refused = await request(record, "PUT", route, { name: "Renamed" }, desktop);
    assert.equal(refused.status, 500, refused.text);
    assert.match(refused.json.message, /cannot read .*projects.json; its bytes were kept/);
    assert.equal(fs.readFileSync(file, "utf8"), damaged);
    const removed = await request(record, "DELETE", route, {}, desktop);
    assert.equal(removed.status, 500, removed.text);
    const addedFolder = path.join(beside, "not-created");
    const added = await request(record, "POST", "kuvo/projects/new", { name: "New", folder: addedFolder, git: false }, desktop);
    assert.equal(added.status, 500, added.text);
    assert.equal(fs.existsSync(addedFolder), false);
    assert.equal(fs.readFileSync(file, "utf8"), damaged);
  }
  // A path which exists but cannot be read as a file is not an absent project list.
  fs.unlinkSync(file);
  fs.mkdirSync(file);
  const unreadable = await request(record, "PUT", route, { name: "Renamed" }, desktop);
  assert.equal(unreadable.status, 500, unreadable.text);
  assert.equal(fs.statSync(file).isDirectory(), true);
  fs.rmdirSync(file);
  projects([{ directory: folder, folders: [] }]);
  const restored = await request(record, "PUT", route, { name: "Renamed" }, desktop);
  assert.deepEqual([restored.status, restored.json.project.name], [200, "Renamed"]);
});
