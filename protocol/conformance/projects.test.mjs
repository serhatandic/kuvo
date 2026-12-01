// Projects are made only on purpose: a session belongs to the project that holds its folder (a
// worktree's by its repository), a folder no project holds is a chat's, make_project adds an
// existing folder as it is, and the projects starting sessions once added for folders now gone
// are taken off once. The frozen reference adds a project wherever a session starts, so it's
// skipped here.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { allowFixtureGit, git } from "./engine.mjs";

const skip = boxBinary().typescript && "The frozen reference adds a project wherever a session starts, and never takes one off.";
const desktop = { "x-kuvo-from": "app" };
const model = { providerID: "grok-cli", id: "acp-test" };

/** A computer whose coding agents are the Grok stand-in, its folders beside its home. */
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

test("a session started in a folder no project holds is a chat in that folder, and makes no project", { skip, timeout: 60000 }, async t => {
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

test("a session in a worktree of a project is that project's, wherever the worktree sits", { skip, timeout: 60000 }, async t => {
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

test("a worktree of a repository no project holds is a chat, not the project whose folder it sits in", { skip, timeout: 60000 }, async t => {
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

test("make_project adds an existing folder as it is, nothing made in it", { skip, timeout: 60000 }, async t => {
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

test("projects sessions' starts added for folders now gone are taken off once; the rest are kept", { skip, timeout: 90000 }, async t => {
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

test("an unreadable project list is kept until it is restored", { skip }, async t => {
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
