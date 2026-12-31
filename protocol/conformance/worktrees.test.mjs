// Worktree location previews use real Git, with a deterministic engine inventory.
import { savedWorktrees } from "./work-store.mjs";
import "./routes.test.mjs";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, isolatedEnv, openLine, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { savedQueue } from "./line.mjs";
import { providers, seedAcpSession } from "./acp.mjs";
import { allowFixtureGit, git } from "./engine.mjs";
import { saveSettings } from "./settings-store.mjs";

// The box makes real checkouts with Git directly, and its conversations are the scripted Antigravity's,
// without an OpenCode server.

test("worktree locations use the main checkout, distinguish projects and never create folders", { timeout: 45000 }, async t => {
  const { computer } = await bench(t);
  const here = await computer("worktree-locations");
  const env = isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const shop = path.join(here.home, "shop");
  const nested = path.join(shop, "web");
  const other = path.join(here.home, "elsewhere", "web");
  const plain = path.join(here.home, "plain");
  const unborn = path.join(here.home, "unborn");
  for (const folder of [nested, other, plain, unborn]) fs.mkdirSync(folder, { recursive: true });
  for (const folder of [shop, other, unborn]) git(env, folder, "init", "-q", "-b", "main");
  for (const folder of [shop, other]) git(env, folder, "commit", "-qm", "First", "--allow-empty");
  write(path.join(shop, ".gitignore"), ".worktrees/\n");
  write(path.join(here.home, "box", "projects.json"), JSON.stringify({ projects: [nested, other, plain, unborn].map(directory => ({ directory })) }));
  here.engine.projects.set("123456abcdef", shop);
  // (The id OpenCode gave the repository, kept in it: the Rust box reads it without starting OpenCode.)
  write(path.join(shop, ".git", "opencode"), "123456abcdef");
  const record = await here.start().ready();
  const where = async directory => {
    const route = "kuvo/worktrees/where" + (directory === undefined ? "" : "?directory=" + encodeURIComponent(directory));
    const answer = await request(record, "GET", route);
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  const defaults = await where();
  assert.equal(defaults.directory, null);
  assert.equal(defaults.default, path.join(here.home, "data", "opencode", "worktree"));
  assert.deepEqual(defaults.projects, [
    { project: nested, name: "web — shop", folder: path.join(defaults.default, "123456"), exists: false, canMake: true },
    { project: other, name: "web — elsewhere", folder: null },
  ]);
  const relative = await where(".worktrees");
  assert.deepEqual(relative.projects.map(({ folder, inside, ignored }) => ({ folder, inside, ignored })), [
    { folder: path.join(shop, ".worktrees"), inside: true, ignored: true },
    { folder: path.join(other, ".worktrees"), inside: true, ignored: false },
  ]);
  const absolute = await where("~/Worktrees");
  assert.equal(absolute.projects[0].folder, path.join(defaults.home, "Worktrees"));
  assert.equal(absolute.projects[0].inside, undefined);
  assert.equal(fs.existsSync(absolute.projects[0].folder), false);
  const blocked = path.join(here.home, "file");
  write(blocked, "not a folder");
  assert.equal((await where(path.join(blocked, "trees"))).projects[0].canMake, false);
  for (const traversal of ["../trees","..\\trees"]) assert.equal((await request(record,"GET","kuvo/worktrees/where?directory="+encodeURIComponent(traversal))).status,403);
});

test("archiving the last session saves its edits and restoring puts them back", { timeout: 60000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("worktree-archive");
  const env = isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project = path.join(here.home, "project");
  write(path.join(project, "file.txt"), "Committed\n");
  git(env, project, "init", "-q", "-b", "main");
  git(env, project, "add", "file.txt");
  git(env, project, "commit", "-qm", "First");
  write(path.join(here.home, "box", "projects.json"), JSON.stringify({ projects: [{ directory: project, name: "Fixture" }] }));
  const record = await here.start().ready();
  const started = await request(record, "POST", "kuvo/sessions", { project: "Fixture", worktree: true, title: "Worktree edits", model: { providerID: "antigravity", id: "acp-test" } }, {}, 45000);
  assert.equal(started.status, 200, started.text);
  const { session, worktree } = started.json;
  assert.equal(worktree.folder, worktree.root);
  const records = () => savedWorktrees(here.home);
  await until(() => records().worktrees.some(tree => tree.root === worktree.root && tree.used), "the worktree to be marked used");
  await until(() => git(env, worktree.root, "symbolic-ref", "--short", "HEAD") === "kuvo/worktree-edits", "the worktree branch to be named after the session");
  write(path.join(worktree.root, "file.txt"), "Edited\n");
  write(path.join(worktree.root, "new.txt"), "Untracked\n");
  const archived = await request(record, "POST", "kuvo/sessions/" + session + "/archive", { archived: true });
  assert.equal(archived.status, 200, archived.text);
  here.engine.emit({ type: "session.metadata.updated", data: { sessionID: session, metadata: { "kuvo.archived": true } } });
  await until(() => !fs.existsSync(worktree.root) && records().restorable?.some(tree => tree.root === worktree.root && tree.snapshot), "the archived checkout to be kept for restoration");
  const restored = await request(record, "POST", "kuvo/worktrees/restore", { folder: worktree.folder });
  assert.equal(restored.status, 200, restored.text);
  assert.equal(restored.json.used,false);
  assert.equal(restored.json.restored,true);
  for (const field of ["head","snapshot","made","prefix"]) assert.equal(restored.json[field],undefined,field);
  assert.equal(fs.readFileSync(path.join(worktree.root, "file.txt"), "utf8"), "Edited\n");
  assert.equal(fs.readFileSync(path.join(worktree.root, "new.txt"), "utf8"), "Untracked\n");
  assert.equal(git(env, worktree.root, "diff", "--cached", "--name-only"), "");
  assert.equal(fs.readFileSync(path.join(project, "file.txt"), "utf8"), "Committed\n");
});

test("the first worktree leaves staged files alone, followers see it and its last deleted session takes it away", { timeout: 60000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("first-worktree");
  const env = isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project = path.join(here.home, "project");
  write(path.join(project, "staged.txt"), "Staged before first commit\n");
  git(env, project, "init", "-q", "-b", "main");
  git(env, project, "add", "staged.txt");
  const record = await here.start().ready();
  const line = await openLine(record, "", "kuvo/worktrees/events", {}, 30000);
  try {
    assert.equal(line.status, 200);
    const frames = line.frames();
    const first = (await frames.next()).value;
    assert.deepEqual(first.worktrees, []);
    const made = await request(record, "POST", "kuvo/worktrees", { project }, {}, 45000);
    assert.equal(made.status, 200, made.text);
    const tree = made.json;
    assert.equal(tree.folder,tree.root);
    assert.equal(git(env, project, "diff", "--cached", "--name-only"), "staged.txt");
    assert.equal(git(env, project, "ls-tree", "--name-only", "HEAD"), "");
    assert.equal(fs.existsSync(path.join(tree.root, "staged.txt")), false);
    let visible;
    do { visible = (await frames.next()).value; } while (!visible?.worktrees.some(row => row.root === tree.root));
    // Publish the whole conversation at once. The watcher only sees the folder arrive.
    const id = "ses_firstTree";
    const staging = path.join(here.home, "incoming");
    seedAcpSession(staging, id, providers.agy, { directory: tree.folder });
    const session = path.join("agents", "sessions", id);
    fs.renameSync(path.join(staging, session), path.join(here.home, session));
    const records = () => savedWorktrees(here.home);
    await until(() => records().worktrees.some(row => row.root === tree.root && row.used), "the worktree to be used");
    // (Kuvo's own mark is kept with it, and told to no one.)
    assert.ok(records().worktrees[0].mark);
    for (const told of [tree, visible.worktrees[0]]) assert.equal("mark" in told, false);
    write(path.join(tree.root, "draft.txt"), "No session will use this\n");
    // The answer sends back what the question named of its worktree: just that goes for good.
    const ask = async () => (await request(record, "GET", `kuvo/sessions/${id}/actions`, undefined, { "x-kuvo-from": "app" })).json;
    const remove = menu => {
      const { confirm } = menu.actions.find(action => action.id === "delete");
      assert.equal(confirm.message, "Its worktree and changes that weren’t committed are deleted too.");
      return request(record, "DELETE", "kuvo/sessions/" + id, { named: confirm.named, seen: menu.seen }, { "x-kuvo-from": "app" }, 30000);
    };
    const before = await ask();
    write(path.join(tree.root, "draft.txt"), "Something else now\n");
    const stale = await remove(before);
    assert.equal(stale.status, 409, stale.text);
    assert.ok(fs.existsSync(path.join(here.home, session)));
    const removed = await remove(await ask());
    assert.equal(removed.status, 200, removed.text);
    await until(() => !fs.existsSync(tree.root) && records().worktrees.length === 0 && records().restorable.length === 0, "the deleted session's worktree to be removed");
    // (Its branch stays: Kuvo deletes none. "+": Git still has the worktree it's checked out in.)
    await until(() => git(env, project, "branch", "--list", "kuvo/*") === "kuvo/acp-fixture", "Git to let go of the worktree, and its branch to stay");
    assert.equal(git(env, project, "for-each-ref", "refs/kuvo/worktrees"), "");
    do { visible = (await frames.next()).value; } while (visible?.worktrees.some(row => row.root === tree.root));
    assert.deepEqual(visible.worktrees, []);
    assert.equal(fs.readFileSync(path.join(project, "staged.txt"), "utf8"), "Staged before first commit\n");
  } finally { line.close(); }
});

test("two sessions that share a worktree, deleted at once, let nothing in it go", { timeout: 60000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("shared-worktree-deleted");
  const env = isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project = path.join(here.home, "project");
  write(path.join(project, "file"), "Fixture\n");
  git(env, project, "init", "-q");
  git(env, project, "add", "file");
  git(env, project, "commit", "-qm", "Fixture");
  const record = await here.start().ready();
  const ask = (method, route, body) => request(record, method, route, body, { "x-kuvo-from": "app" }, 30000);
  const tree = (await ask("POST", "kuvo/worktrees", { project })).json;
  const records = () => savedWorktrees(here.home);
  const begin = async () => (await ask("POST", "kuvo/sessions", { folder: tree.root, model: { providerID: "antigravity", id: "acp-test" } })).json.session;
  const both = [await begin(), await begin()];
  write(path.join(tree.root, "draft.txt"), "Mine\n");
  const question = async id => (await ask("GET", `kuvo/sessions/${id}/actions`)).json.actions.find(action => action.id === "delete").confirm;
  // Each question sees the other session, so neither names what's in it.
  const asked = await Promise.all(both.map(question));
  for (const confirm of asked) assert.deepEqual([confirm.message, confirm.named], ["This can’t be undone.", undefined]);
  const gone = await Promise.all(both.map((id, at) => ask("DELETE", "kuvo/sessions/" + id, { named: asked[at].named })));
  assert.deepEqual(gone.map(reply => reply.status), [200, 200]);
  const [left] = records().worktrees;
  assert.equal(left.root, tree.root);
  assert.equal(left.named, undefined);
  assert.equal(fs.readFileSync(path.join(tree.root, "draft.txt"), "utf8"), "Mine\n");
});

test("worktree records written by a newer version are refused without changes", async t => {
  const { computer } = await bench(t);
  const here = await computer("future-worktree-records");
  const file = path.join(here.home, "box", "worktrees.json");
  const future = '{"formatVersion":2,"future":["keep"]}';
  write(file, future);
  const record = await here.start().ready();
  for (const [method, route, body] of [
    ["GET", "kuvo/worktrees"],
    ["POST", "kuvo/worktrees/record", { removed: true, project: path.join(here.home,"project"), folder: path.join(here.home,"gone") }],
  ]) {
    const response = await request(record, method, route, body);
    assert.equal(response.status, 409, response.text);
    assert.match(response.json.message, /Worktree records format version 2/);
    assert.equal(fs.readFileSync(file, "utf8"), future);
  }
});

test("a title heard after restart names an unpushed branch once, avoiding names in use", { timeout: 45000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("worktree-branch-names");
  const env = isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project = path.join(here.home, "project");
  const tree = path.join(here.home, "rename");
  const pushed = path.join(here.home, "pushed");
  write(path.join(project, "file"), "First\n");
  git(env, project, "init", "-q", "-b", "main");
  git(env, project, "add", "-A");
  git(env, project, "commit", "-qm", "First");
  git(env, project, "branch", "kuvo/ispravit-vhod");
  git(env, project, "worktree", "add", "-qb", "kuvo/initial", tree);
  git(env, project, "worktree", "add", "-qb", "kuvo/previously-pushed", pushed);
  git(env, project, "update-ref", "refs/remotes/origin/kuvo/previously-pushed", "HEAD");
  const recordFile = path.join(here.home, "box", "worktrees.json");
  write(recordFile, JSON.stringify({ worktrees: [ [tree,"kuvo/initial"], [pushed,"kuvo/previously-pushed"] ].map(([root,branch]) => ({ project, root, folder:root, branch, base:"main", made:branch, prefix:"kuvo/" })) }));
  const { sessionOf } = await import("./engine.mjs");
  const first = sessionOf({ id:"ses_treeTitle", directory:tree, title:"Исправить вход" });
  const second = sessionOf({ id:"ses_pushedTitle", directory:pushed, title:"Another title" });
  for (const row of [first, second]) here.agents.seed(row.id, { title: row.title, directory: row.location.directory });
  const record = await here.start().ready();
  await until(() => {
    const saved = savedWorktrees(here.home)?.worktrees;
    return saved?.find(row => row.root === tree)?.branch === "kuvo/ispravit-vhod-2";
  }, "the saved title to rename the unpushed branch");
  assert.equal(git(env, tree, "symbolic-ref", "--short", "HEAD"), "kuvo/ispravit-vhod-2");
  assert.equal(git(env, pushed, "symbolic-ref", "--short", "HEAD"), "kuvo/previously-pushed");
  const renamed = await request(record,"POST","kuvo/sessions/"+first.id+"/rename",{title:"Another name"});
  assert.equal(renamed.status,200,renamed.text);
  here.engine.emit({type:"session.renamed",data:{sessionID:first.id}});
  const records = await request(record,"GET","kuvo/worktrees?records=1");
  assert.equal(records.status,200,records.text);
  assert.equal(records.json.worktrees.find(row => row.root === tree).branch,"kuvo/ispravit-vhod-2");
  assert.equal(git(env, tree, "symbolic-ref", "--short", "HEAD"), "kuvo/ispravit-vhod-2");
});

test("a checkout on no branch comes back on the commit it was on, with no branch made for it", { timeout: 60000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("worktree-detached");
  const env = isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project = path.join(here.home, "project");
  write(path.join(project,"file"),"First\n");
  git(env,project,"init","-q","-b","main");
  git(env,project,"add","-A");
  git(env,project,"commit","-qm","First");
  const record = await here.start().ready();
  const made = await request(record,"POST","kuvo/worktrees",{project},{},45000);
  assert.equal(made.status,200,made.text);
  const {root,folder} = made.json;
  here.agents.seed("ses_detached",{directory:folder});
  await until(() => savedWorktrees(here.home).worktrees.some(tree => tree.root===root && tree.used), "session to use checkout");
  git(env,root,"checkout","--detach","-q");
  write(path.join(root,"file"),"Detached edit\n");
  git(env,root,"commit","-qam","Detached commit");
  const commit = git(env,root,"rev-parse","HEAD");
  const branches = git(env,project,"branch","--format=%(refname)");
  const archived = await request(record,"POST","kuvo/sessions/ses_detached/archive",{archived:true});
  assert.equal(archived.status,200,archived.text);
  await until(()=>!fs.existsSync(root),"the archived checkout to be put away");
  assert.equal(git(env,project,"branch","--format=%(refname)"),branches);
  const restored = await request(record,"POST","kuvo/worktrees/restore",{folder});
  assert.equal(restored.status,200,restored.text);
  assert.equal(git(env,root,"rev-parse","HEAD"),commit);
  assert.equal(git(env,root,"branch","--show-current"),"");
  assert.equal(fs.readFileSync(path.join(root,"file"),"utf8"),"Detached edit\n");
});

// (On the Rust box the refused archive is its agents' store refusing the change: a folder it can't
// write, which Windows doesn't refuse.)
const refusesWrites = process.platform === "win32" && "Windows doesn't refuse a write to a read-only folder.";
test("project removal archives its filed conversations and keeps the project on a refused archive", { timeout: 45000, skip: refusesWrites }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("archive-project");
  const project = path.join(here.home,"project");
  const other = path.join(here.home,"other-folder");
  const oldTree = path.join(here.home,"removed-tree");
  const filedFolder = path.join(here.home,"filed");
  const unrelated = path.join(here.home,"unrelated");
  write(path.join(here.home,"box","projects.json"),JSON.stringify({projects:[{directory:project,name:"Project",folders:[other]}]}));
  write(path.join(here.home,"box","worktrees.json"),JSON.stringify({removed:{[oldTree]:project}}));
  const { sessionOf } = await import("./engine.mjs");
  for (const [id,directory] of [["ses_project",project],["ses_otherFolder",other],["ses_removedTree",oldTree],["ses_filed",filedFolder],["ses_unrelated",unrelated]]) {
    const row=sessionOf({id,directory});
    if (id==="ses_filed") row.metadata={kuvo:{filed:{folder:filedFolder,project}}};
    here.agents.seed(id,{directory,...(row.metadata?{metadata:row.metadata}:{})});
  }
  const record=await here.start().ready();
  const route="kuvo/projects?directory="+encodeURIComponent(project);
  const held=path.join(here.home,"agents","sessions","ses_removedTree");
  fs.chmodSync(held,0o555);
  const refused=await request(record,"DELETE",route);
  assert.equal(refused.status,409,refused.text);
  assert.equal(refused.json.archived,3);
  assert.equal(refused.json.kept,1);
  assert.deepEqual(refused.json.sessions.toSorted(),["ses_filed","ses_otherFolder","ses_project"]);
  assert.equal((await request(record,"GET","kuvo/projects")).json.projects[0].removed,undefined);
  fs.chmodSync(held,0o755);
  const retry=await request(record,"DELETE",route);
  assert.equal(retry.status,200,retry.text);
  assert.deepEqual(retry.json,{archived:1,sessions:["ses_removedTree"]});
  assert.equal((await request(record,"GET","kuvo/projects")).json.projects[0].removed,true);
  const unrelatedNow=JSON.parse(fs.readFileSync(path.join(here.home,"agents","sessions","ses_unrelated","session.json"),"utf8"));
  assert.equal(unrelatedNow.metadata?.["kuvo.archived"],undefined);
});

test("a shared checkout stays for its open or working sessions and when the run list cannot be read", { timeout: 90000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here=await computer("shared-worktree");
  const env=isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project=path.join(here.home,"project");
  write(path.join(project,"file"),"First\n");
  git(env,project,"init","-q","-b","main");
  git(env,project,"add","-A");
  git(env,project,"commit","-qm","First");
  const record=await here.start().ready();
  const made=await request(record,"POST","kuvo/worktrees",{project},{},45000);
  assert.equal(made.status,200,made.text);
  const {root,folder}=made.json;
  let made_=0;
  const create=async title=>{
    const id="ses_shared"+(++made_);
    here.agents.seed(id,{title,directory:folder});
    return id;
  };
  const first=await create("First session");
  const second=await create("Second session");
  const records=()=>savedWorktrees(here.home);
  await until(()=>records().worktrees.some(row=>row.root===root&&row.used),"the checkout to be used");
  const archive=async id=>{
    const response=await request(record,"POST","kuvo/sessions/"+id+"/archive",{archived:true});
    assert.equal(response.status,200,response.text);
    here.engine.emit({type:"session.metadata.updated",data:{sessionID:id,metadata:{"kuvo.archived":true}}});
  };
  await archive(first);
  assert.equal(fs.statSync(root).isDirectory(),true);
  fs.writeFileSync(path.join(root,"draft.txt"),"Second session's edit\n");
  await here.agents.holdTurn(second);
  await archive(second);
  assert.equal(fs.statSync(root).isDirectory(),true);
  // (The Rust box's coding agents run inside it: who's at work can always be said there.)
  await here.agents.finishTurn(second);
  await until(()=>!fs.existsSync(root)&&records().restorable.some(row=>row.root===root&&row.snapshot),"the last turn to end before keeping the checkout");
});

test("a saved checkout keeps the contents through the repository's normal clean and smudge filters", { timeout: 60000 }, async t => {
  const { computer }=await bench(t, { agents: true });
  const here=await computer("worktree-filter");
  const env=isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project=path.join(here.home,"project");
  write(path.join(project,"file.txt"),"initial\n");
  write(path.join(project,".gitattributes"),"file.txt filter=letters\n");
  git(env,project,"init","-q","-b","main");
  git(env,project,"config","filter.letters.clean","tr a-z A-Z");
  git(env,project,"config","filter.letters.smudge","tr A-Z a-z");
  git(env,project,"config","filter.letters.required","true");
  git(env,project,"add","-A");
  git(env,project,"commit","-qm","First");
  const record=await here.start().ready();
  const made=await request(record,"POST","kuvo/worktrees",{project},{},45000);
  assert.equal(made.status,200,made.text);
  const {root,folder}=made.json;
  let id="ses_filtered";
  here.agents.seed(id,{directory:folder});
  const records=()=>savedWorktrees(here.home);
  await until(()=>records().worktrees.some(row=>row.root===root&&row.used),"the checkout to be used");
  fs.writeFileSync(path.join(root,"file.txt"),"edited\n");
  const archived=await request(record,"POST","kuvo/sessions/"+id+"/archive",{archived:true});
  assert.equal(archived.status,200,archived.text);
  here.engine.emit({type:"session.metadata.updated",data:{sessionID:id,metadata:{"kuvo.archived":true}}});
  const saved=await until(()=>records().restorable?.find(row=>row.root===root&&row.snapshot),"the filtered snapshot to be saved");
  assert.equal(git(env,project,"for-each-ref","refs/kuvo/worktrees"),"");
  const stores=path.join(here.home,"box","put-away-git");
  const [store]=fs.readdirSync(stores);
  const alternate={...env,GIT_ALTERNATE_OBJECT_DIRECTORIES:path.join(stores,store,"objects")};
  assert.equal(git(alternate,project,"show",saved.snapshot+":file.txt"),"EDITED");
  const restored=await request(record,"POST","kuvo/worktrees/restore",{folder});
  assert.equal(restored.status,200,restored.text);
  assert.equal(fs.readFileSync(path.join(root,"file.txt"),"utf8"),"edited\n");
});

test("a retained coding-agent conversation names and keeps its checkout, and the conversation hears the name", { timeout: 60000 }, async t => {
  const { boxBinary, readJSON }=await import("./adapter.mjs");
  const { claudeEnvironment, seedSession, stopFixtureHolders }=await import("./claude.mjs");
  const binary=boxBinary();
  const { computer }=await bench(t);
  const here=await computer("native-worktree",binary,folder=>{
    const fixture=claudeEnvironment(binary,path.join(folder,"box"),isolatedEnv(folder),{turns:true});
    return {...fixture, PATH:fixture.PATH+path.delimiter+process.env.PATH};
  });
  const env=isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project=path.join(here.home,"project");
  const root=path.join(here.home,"tree");
  write(path.join(project,"file"),"First\n");
  git(env,project,"init","-q","-b","main");
  git(env,project,"add","-A");
  git(env,project,"commit","-qm","First");
  git(env,project,"worktree","add","-qb","kuvo/initial",root);
  write(path.join(here.home,"box","worktrees.json"),JSON.stringify({worktrees:[{project,root,folder:root,branch:"kuvo/initial",made:"kuvo/initial",prefix:"kuvo/",base:"main"}]}));
  const native="ses_claudeWorktree";
  seedSession(here.home,native,{directory:root});
  let box;
  try {
    box=here.start();
    const record=await box.ready();
    const branch="kuvo/claude-fixture";
    await until(()=>git(env,root,"symbolic-ref","--short","HEAD")===branch,"the native conversation to name the checkout",20000);
    const agentFile=path.join(here.home,"agents","sessions",native,"agent.json");
    await until(()=>fs.existsSync(agentFile)&&readJSON(agentFile).kuvoInstructions?.["kuvo.worktree"]?.includes(branch),"the native conversation to hear its branch");
    const listed=await request(record,"GET","kuvo/worktrees");
    assert.equal(listed.status,200,listed.text);
    assert.equal(listed.json.worktrees.find(row=>row.path===root).sessions,1);
    assert.equal(fs.existsSync(root),true);
  } finally {
    await box?.stop();
    await stopFixtureHolders(here.home);
  }
});

test("a stopped engine still previews a chosen folder for an existing repository on an unborn branch", async t=>{
  const {computer}=await bench(t);
  const here=await computer("worktree-where-parked");
  const env=isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project=path.join(here.home,"project");
  fs.mkdirSync(project);
  git(env,project,"init","-q","-b","main");
  git(env,project,"commit","-qm","First","--allow-empty");
  git(env,project,"checkout","-q","--orphan","other");
  write(path.join(here.home,"box","projects.json"),JSON.stringify({projects:[{directory:project}]}));
  // A parked engine: the fixture process is still owned by the test, not known to the resident.
  fs.unlinkSync(path.join(here.home,"run","engine.json"));
  const record=await here.start().ready();
  const defaults=await request(record,"GET","kuvo/worktrees/where");
  assert.equal(defaults.status,200,defaults.text);
  assert.deepEqual(defaults.json.projects,[{project,name:"project",folder:null}]);
  const named=await request(record,"GET","kuvo/worktrees/where?directory="+encodeURIComponent(path.join(here.home,"trees")));
  assert.equal(named.status,200,named.text);
  assert.deepEqual(named.json.projects,[{project,name:"project",folder:path.join(here.home,"trees"),exists:false,canMake:true}]);
  assert.equal(fs.existsSync(path.join(here.home,"run","engine.json")),false);
});

test("an old Mac record is taken over once and then follows the checkout's kept branch", async t=>{
  const {computer}=await bench(t);
  const here=await computer("worktree-old-record");
  const env=isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project=path.join(here.home,"project");
  const root=path.join(here.home,"tree");
  fs.mkdirSync(project);
  git(env,project,"init","-q","-b","main");
  git(env,project,"commit","-qm","First","--allow-empty");
  git(env,project,"worktree","add","-qb","old-branch",root);
  const record=await here.start().ready();
  const given={project,root,branch:"old-branch",base:"main"};
  assert.equal((await request(record,"POST","kuvo/worktrees/record",given)).status,200);
  assert.equal((await request(record,"POST","kuvo/worktrees/record",{...given,branch:"other"})).status,200);
  const listed=await request(record,"GET","kuvo/worktrees?records=1");
  assert.equal(listed.status,200,listed.text);
  assert.deepEqual(listed.json.worktrees,[{...given,folder:root}]);
  const gone=path.join(here.home,"gone");
  assert.equal((await request(record,"POST","kuvo/worktrees/record",{removed:true,folder:gone,project})).status,200);
  const projects=await request(record,"GET","kuvo/projects");
  assert.equal(projects.status,200,projects.text);
  assert.equal(projects.json.worktrees[gone],project);
});

// A project with worktrees, on a computer of its own, and what Storage says of them.
async function roomy(t,name){
  const {computer}=await bench(t,{agents:true});
  const here=await computer(name);
  const env=isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project=path.join(here.home,"project");
  write(path.join(project,"file"),"Initial\n");
  write(path.join(project,".gitignore"),".env\nnode_modules\n");
  git(env,project,"init","-q","-b","main");
  git(env,project,"add","-A");
  git(env,project,"commit","-qm","First");
  write(path.join(here.home,"box","projects.json"),JSON.stringify({projects:[{directory:project,name:"Shop"}]}));
  const record=await here.start().ready();
  const ask=here.connect(record);
  const page=async()=>{
    const result=await ask("GET","kuvo/settings/storage");
    assert.equal(result.status,200,result.text);
    return result.json;
  };
  const row=(shown,id)=>shown.groups.flatMap(g=>g.rows).find(r=>r.id===id);
  const make=async (id,used={})=>{
    const made=await ask("POST","kuvo/worktrees",{project},undefined,45000);
    assert.equal(made.status,200,made.text);
    here.agents.seed(id,{title:id,directory:made.json.folder,...used});
    // (Its branch is named after the session: Git is left alone from then on.)
    await until(()=>git(env,made.json.root,"branch","--show-current")!==made.json.branch,"the branch to be named after its session",20000);
    return made.json.root;
  };
  return {here,env,project,ask,page,row,make};
}

test("Storage is where the folder for new worktrees is chosen, and says what's wrong with it", {timeout:60000}, async t=>{
  const {project,ask,page,row}=await roomy(t,"worktree-folder");
  const folder=row(await page(),"worktrees-folder");
  assert.equal(folder.value,"");
  const selected=path.join(project,".trees");
  const changed=await ask("PATCH","kuvo/settings/storage",{row:folder.id,was:folder.revision,value:selected});
  assert.equal(changed.status,200,changed.text);
  const now=row(changed.json,"worktrees-folder");
  assert.deepEqual([now.value,now.tone],[selected,"warning"]);
  assert.match(now.line,/repository/);
  const made=await ask("POST","kuvo/worktrees",{project},undefined,45000);
  assert.equal(made.status,200,made.text);
  assert.equal(path.dirname(fs.realpathSync(made.json.root)),fs.realpathSync(selected));
});

test("Storage puts away the worktrees you're done with, and one comes back whole with its session's next message", {timeout:120000}, async t=>{
  const {here,env,project,ask,page,row,make}=await roomy(t,"worktree-room");
  const [done,busy]=[await make("ses_roomDone"),await make("ses_roomBusy")];
  // One merged, with what Git ignores in it; the other still being worked on.
  write(path.join(done,"file"),"Merged\n");
  git(env,done,"commit","-qam","Merged");
  git(env,project,"merge","-q","--ff-only",git(env,done,"rev-parse","HEAD"));
  write(path.join(done,".env"),"KEY=mine\n");
  write(path.join(done,"node_modules","one","index.js"),"built\n");
  write(path.join(busy,"draft"),"Not committed\n");
  await here.agents.holdTurn("ses_roomBusy");
  const shown=await until(async()=>{
    const all=await page();
    return row(all,"worktrees-done")?.actions&&row(all,"worktrees-in-use")?.pick.items[0].state==="going"&&all;
  },"Storage to list the merged worktree and the one at work",30000);
  assert.equal(row(shown,"worktrees-done").title,"1 worktree you’re done with");
  const picks=row(shown,"worktrees-in-use").pick.items;
  assert.deepEqual(picks.map(each=>[each.title,each.can.why]),[["ses_roomBusy","An agent works in it."]]);
  // Picked all the same, one at work stays.
  const picked=await ask("POST","kuvo/settings/storage/worktrees-in-use/put-away",{was:row(shown,"worktrees-in-use").revision,values:{trees:[picks[0].id]}},undefined,45000);
  assert.ok([200,403,409].includes(picked.status),picked.text);
  const at=row(await until(async()=>{const all=await page();return row(all,"worktrees-done")?.actions&&all;},"Storage to settle",30000),"worktrees-done");
  const put=await ask("POST","kuvo/settings/storage/worktrees-done/put-away",{was:at.revision},undefined,45000);
  assert.equal(put.status,200,put.text);
  await until(()=>!fs.existsSync(done),"the merged worktree to be put away",30000).catch(async error=>{throw new Error(error.message+", but it said "+JSON.stringify((await page()).groups[1]));});
  // (Gone from its place, it's only set aside: a message then brings all of it back as it was.)
  await until(async()=>row(await page(),"putting-away")?.state==="done","putting it away to be over",30000);
  assert.equal(fs.readFileSync(path.join(busy,"draft"),"utf8"),"Not committed\n");
  await here.agents.finishTurn("ses_roomBusy");
  // Its session goes on: it's there again before the agent hears a word.
  const sent=await ask("POST","kuvo/sessions/ses_roomDone/send",{id:"msg_roomGoesOn",words:"Go on",delivery:"steer"},undefined,45000);
  assert.equal(sent.status,200,sent.text);
  await until(()=>here.agents.prompts().some(prompt=>prompt.includes("Go on")),"the message to reach the agent",30000);
  assert.equal(fs.readFileSync(path.join(done,"file"),"utf8"),"Merged\n");
  assert.equal(fs.readFileSync(path.join(done,".env"),"utf8"),"KEY=mine\n");
  assert.equal(fs.existsSync(path.join(done,"node_modules")),false);
  assert.ok(here.agents.prompts().some(prompt=>prompt.includes("node_modules")),"the agent is told what isn't there");
});

test("Storage's deletion preview leaves a worktree's Git index alone", {timeout:60000}, async t=>{
  const {env,ask,make}=await roomy(t,"worktree-preview");
  const root=await make("ses_preview");
  const file=path.join(root,"file");
  const index=path.join(git(env,root,"rev-parse","--absolute-git-dir"),"index");
  // Same contents, different timestamp. An ordinary git status will refresh the
  // index, making Put Away see a change between its two checks.
  const earlier=new Date(Date.now()-60000);
  fs.utimesSync(file,earlier,earlier);
  const before=fs.readFileSync(index);
  const preview=await ask("POST","kuvo/sessions/deletes",{sessions:["ses_preview"],each:true});
  assert.equal(preview.status,200,preview.text);
  assert.ok(preview.json.each.ses_preview);
  assert.deepEqual(fs.readFileSync(index),before);
  git({...env,GIT_OPTIONAL_LOCKS:"1"},root,"status","--porcelain");
  assert.notDeepEqual(fs.readFileSync(index),before);
});

test("a worktree put away whose session was deleted comes back whole from Storage", {timeout:120000}, async t=>{
  const {here,project,ask,page,row,make}=await roomy(t,"worktree-alone");
  const root=await make("ses_alone",{created:Date.now(),updated:Date.now()});
  write(path.join(root,"draft"),"Not committed\n");
  write(path.join(root,".env"),"KEY=mine\n");
  // (Used today, it goes only as it's picked, once its session is checked.)
  let said;
  const why=error=>{throw new Error(error.message+", but it said "+JSON.stringify(said?.groups[1]));};
  const listed=await until(async()=>{said=await page();const each=row(said,"worktrees-in-use");return each?.pick.items[0]&&!each.pick.items[0].can?.why&&each;},"Storage to say the worktree may go",30000).catch(why);
  const put=await ask("POST","kuvo/settings/storage/worktrees-in-use/put-away",{was:listed.revision,values:{trees:[listed.pick.items[0].id]}},undefined,45000);
  assert.equal(put.status,200,put.text);
  await until(async()=>{said=await page();return row(said,"putting-away")?.state==="done"&&!fs.existsSync(root);},"the worktree to be put away",30000).catch(why);
  assert.equal(row(await page(),"worktrees-alone"),undefined,"its session brings it back");
  // Deleted where nobody was asked about what's in it: that's kept.
  const gone=await ask("DELETE","kuvo/sessions/ses_alone",{},undefined,45000);
  assert.equal(gone.status,200,gone.text);
  const alone=await until(async()=>row(await page(),"worktrees-alone"),"Storage to list it without its session",30000);
  assert.equal(alone.title,"1 worktree without a session");
  assert.match(alone.pick.items[0].line,/goes in 7 days$/);
  const back=await ask("POST","kuvo/settings/storage/worktrees-alone/put-back",{was:alone.revision,values:{trees:[alone.pick.items[0].id]}},undefined,45000);
  assert.equal(back.status,200,back.text);
  assert.equal(fs.readFileSync(path.join(root,"draft"),"utf8"),"Not committed\n");
  assert.equal(fs.readFileSync(path.join(root,".env"),"utf8"),"KEY=mine\n");
  assert.equal(row(back.json,"worktrees-alone"),undefined);
  // It's a worktree here again, for another session to go on in.
  const trees=await ask("GET","kuvo/worktrees");
  assert.equal(trees.status,200,trees.text);
  assert.ok(trees.text.includes(path.basename(root)),trees.text);
});

test("Storage deletes only the old sessions it showed, with the saved changes it said go with them", {timeout:120000}, async t=>{
  const {computer}=await bench(t,{agents:true});
  const here=await computer("storage-old-stale");
  const project=path.join(here.home,"project");
  const gone=path.join(here.home,"put-away-tree");
  fs.mkdirSync(project,{recursive:true});
  write(path.join(here.home,"box","projects.json"),JSON.stringify({projects:[{directory:project}]}));
  const record=saved=>write(path.join(here.home,"box","worktrees.json"),JSON.stringify({
    worktrees:[],
    restorable:[{root:gone,folder:gone,project,branch:"old",head:"fixture",...(saved?{snapshot:"saved-changes"}:{})}],
  }));
  record(false);
  const all=["ses_oldOne","ses_oldTwo","ses_oldSaved","ses_oldWorks"];
  for (const id of all) here.agents.seed(id,{title:id,directory:id==="ses_oldSaved"?gone:project});
  here.agents.seed("ses_oldPinned",{title:"Pinned",directory:project,metadata:{"kuvo.pinned":true}});
  here.agents.seed("ses_oldNot",{title:"Used today",directory:project,created:Date.now(),updated:Date.now()});
  const ask=here.connect(await here.start().ready());
  const note=row=>row.actions[0].form.fields[0].choices[0].note??"";
  let last;
  const shown=async(ids,holds=()=>true)=>until(async()=>{
    const result=await ask("GET","kuvo/settings/storage");
    assert.equal(result.status,200,result.text);
    const row=result.json.groups.flatMap(g=>g.rows).find(r=>r.id==="old-sessions");
    last=row;
    return Array.isArray(row?.value)&&JSON.stringify(row.value.map(each=>each.id).sort())===JSON.stringify([...ids].sort())&&holds(row)&&row;
  },"Storage to list "+ids.join(", "),40000).catch(error=>{throw new Error(error.message+", but it said "+JSON.stringify(last));});
  const remove=(row,days="30")=>ask("POST","kuvo/settings/storage/old-sessions/delete",{was:row.actions[0].form.revision,values:{days}},undefined,45000);
  const kept=()=>[...all,"ses_oldPinned","ses_oldNot"].filter(id=>fs.existsSync(path.join(here.home,"agents/sessions",id,"session.json")));
  const every=kept();
  const SAVED="The changes kept to restore their worktree go too.";

  // Since it was read, one had changes saved, one was archived by hand and one started work. What
  // was read never said so: each is left as it is, whatever becomes of the fourth.
  let read=await shown(all);
  assert.equal(read.title,"4 sessions not used for 30 days");
  assert.equal(note(read),"");
  const was=id=>read.value.find(each=>each.id===id).was;
  record(true);
  assert.equal((await ask("POST","kuvo/sessions/ses_oldOne/archive",{archived:true})).status,200);
  await here.agents.holdTurn("ses_oldWorks");
  const first=await remove(read);
  assert.ok([200,409].includes(first.status),first.text);
  for (const id of ["ses_oldSaved","ses_oldOne","ses_oldWorks"]) assert.equal((await ask("DELETE","kuvo/sessions/"+id,{was:was(id)})).status,409,id);
  assert.deepEqual(kept().filter(id=>id!=="ses_oldTwo"),every.filter(id=>id!=="ses_oldTwo"));

  // Read again: only those not used, nor at work, go. (None is of an age it doesn't offer.)
  read=await until(async()=>{
    const result=await ask("GET","kuvo/settings/storage");
    const row=result.json.groups.flatMap(g=>g.rows).find(r=>r.id==="old-sessions");
    const ids=row?.value?.map(each=>each.id)??[];
    return !ids.includes("ses_oldWorks")&&["ses_oldOne","ses_oldSaved"].every(id=>ids.includes(id))&&note(row)===SAVED&&row.value.find(each=>each.id==="ses_oldOne").was.archived&&row;
  },"Storage to leave out the one at work and say what goes with the others",40000);
  assert.equal((await remove(read,"7")).status,400);
  const deleted=await remove(read);
  assert.equal(deleted.status,200,deleted.text);
  assert.deepEqual(kept(),["ses_oldWorks","ses_oldPinned","ses_oldNot"]);
  await here.agents.finishTurn("ses_oldWorks");
});

// A session not used in a long time, with a side chat, on a computer of its own.
async function besideStorage(t,name,seeds=()=>{}){
  const {computer}=await bench(t,{agents:true});
  const here=await computer(name);
  const old=Date.now()-100*86400000;
  const seed=(id,metadata,messages)=>here.agents.seed(id,{title:id,created:old,updated:old,metadata,messages});
  const main="ses_storageMain", side="ses_storageSide";
  seed(main);
  seed(side,{kuvo:{sideOf:main}});
  seeds(seed);
  const ask=here.connect(await here.start().ready());
  const read=async id=>{
    const result=await ask("GET","kuvo/settings/storage");
    assert.equal(result.status,200,result.text);
    return result.json.groups.flatMap(g=>g.rows).find(r=>r.id===id);
  };
  const ids=row=>Array.isArray(row?.value)?row.value.map(each=>each.id).sort():[];
  let last;
  const shown=()=>until(async()=>{
    const row=last=await read("old-sessions");
    return ids(row).join()===main&&row;
  },"Storage to list "+main,30000).catch(error=>{throw new Error(error.message+", but it said "+JSON.stringify(last));});
  const remove=row=>ask("POST","kuvo/settings/storage/old-sessions/delete",{was:row.actions[0].form.revision,values:{days:"30"}},undefined,45000);
  return {
    here, ask, read, ids, main, side, shown, remove,
    direct:row=>ask("DELETE","kuvo/sessions/"+main,{was:row.value[0].was}),
    kept:()=>[main,side].map(id=>fs.existsSync(path.join(here.home,"agents/sessions",id,"session.json"))),
    // (With nothing going on, they go together.)
    goes:()=>until(async()=>{
      const read=await ask("POST","kuvo/sessions/deletes",{sessions:[main],each:true});
      const last=await ask("DELETE","kuvo/sessions/"+main,{was:read.json.each[main].was});
      assert.ok([200,409].includes(last.status),last.text);
      return [main,side].every(id=>!fs.existsSync(path.join(here.home,"agents/sessions",id)));
    },"the session to be deleted with its side chat",30000),
  };
}

test("Storage keeps an old session whose side chat was used since, and never takes a side chat by itself", {timeout:60000}, async t=>{
  const {read,ids,main}=await besideStorage(t,"storage-side-age",seed=>{
    const now=Date.now();
    seed("ses_oldAlone");
    seed("ses_oldMain");
    seed("ses_oldMainSide",{kuvo:{sideOf:"ses_oldMain"}},[
      {type:"user",text:"Look into this",time:{created:now}},
      {type:"assistant",content:[{type:"text",text:"Done."}],time:{created:now,completed:now}},
      {type:"idle",time:{created:now}},
    ]);
  });
  const row=await until(async()=>{
    const row=await read("old-sessions");
    return ids(row).includes("ses_oldAlone")&&row;
  },"Storage to list the old sessions",30000);
  assert.deepEqual(ids(row),["ses_oldAlone",main]);
});

test("Storage keeps an old session whose side chat took a turn since it was read", {timeout:120000}, async t=>{
  const {here,read,ids,main,side,shown,remove,direct,kept}=await besideStorage(t,"storage-side-used");
  const row=await shown();
  await here.agents.holdTurn(side);
  await here.agents.finishTurn(side);
  const [whole,alone]=[await remove(row),await direct(row)];
  // (Storage deletes the others of its list all the same.)
  assert.deepEqual([whole.status,alone.status,...kept()],[200,409,true,true],whole.text);
  // Used today, it isn't an old one any more.
  await until(async()=>!ids(await read("old-sessions")).includes(main),"Storage to leave out the session just used",30000);
});

test("Storage keeps an old session while a message waits for its side chat", {timeout:120000}, async t=>{
  const {here,ask,read,ids,main,side,shown,remove,direct,kept,goes}=await besideStorage(t,"storage-side-waits");
  const at="kuvo/sessions/"+side;
  assert.equal((await ask("POST",at+"/stop",{})).status,200);
  const words="Still needed for later";
  const sent=await ask("POST",at+"/send",{id:"msg_storageSideWaits",words,delivery:"queue"});
  assert.equal(sent.status,200,sent.text);
  assert.deepEqual(sent.json,{waits:true});
  const waiting=()=>savedQueue(here.home,side)?.waiting.some(row=>row.id==="msg_storageSideWaits")??false;
  // (Read with the message there already: Storage leaves the session out, and says no more.)
  const whole=await remove(await shown());
  assert.deepEqual([whole.status,...kept(),waiting()],[200,true,true,true],whole.text);
  assert.equal((await direct(await shown())).status,409);
  assert.deepEqual([...kept(),waiting()],[true,true,true]);
  assert.ok(!here.agents.prompts().some(prompt=>prompt.includes(words)));

  // Let on, the message reaches the agent: nothing of it was lost.
  assert.equal((await ask("POST",at+"/queue/resume",{})).status,200);
  await until(()=>here.agents.prompts().some(prompt=>prompt.includes(words)),"The message that waited was never sent.",20000);
  // Used today, it isn't an old one any more. Deleted by hand, both go.
  await until(async()=>!ids(await read("old-sessions")).includes(main),"Storage to leave out the session just used",30000);
  await goes();
});

test("new checkouts use the chosen folder and current commit, and a refused branch leaves nothing behind", { timeout: 60000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("native-checkout");
  const env = isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project = path.join(here.home, "project");
  const parent = path.join(here.home, "chosen");
  write(path.join(project, "file"), "First\n");
  git(env, project, "init", "-q", "-b", "main");
  git(env, project, "add", "-A");
  git(env, project, "commit", "-qm", "First");
  git(env, project, "switch", "-qc", "topic");
  write(path.join(project, "file"), "Topic\n");
  git(env, project, "commit", "-qam", "Topic");
  const head = git(env, project, "rev-parse", "HEAD");
  write(path.join(project, "file"), "Uncommitted\n");
  write(path.join(parent, "existing", "sentinel"), "Keep this.");
  saveSettings(here.home, { worktree: { directory: parent }, branch_prefix: "blocked/" });
  git(env, project, "branch", "blocked");
  const ask = here.connect(await here.start().ready());
  const before = git(env, project, "worktree", "list", "--porcelain");
  const refused = await ask("POST", "kuvo/worktrees", { project });
  assert.equal(refused.status, 400, refused.text);
  assert.equal(git(env, project, "worktree", "list", "--porcelain"), before);
  assert.deepEqual(fs.readdirSync(parent), ["existing"]);
  assert.deepEqual((await ask("GET", "kuvo/worktrees?records=1")).json.worktrees, []);
  assert.equal(git(env, project, "rev-parse", "blocked"), head);
  const patched = await ask("PATCH", "kuvo/config", { changes: [{ path: ["branch_prefix"], value: "kuvo/", was: "blocked/" }] });
  assert.equal(patched.status, 200, patched.text);
  // Git can register a checkout and then report failure (a post-checkout hook refused it).
  const hook = path.join(project, ".git", "hooks", "post-checkout");
  write(hook, "#!/bin/sh\nexit 1\n", { mode: 0o755 });
  const failedCheckout = await ask("POST", "kuvo/worktrees", { project });
  assert.equal(failedCheckout.status, 400, failedCheckout.text);
  assert.equal(git(env, project, "worktree", "list", "--porcelain"), before);
  assert.deepEqual(fs.readdirSync(parent), ["existing"]);
  assert.deepEqual((await ask("GET", "kuvo/worktrees?records=1")).json.worktrees, []);
  // Simulate a branch becoming occupied as the checkout is made. The generated folder name
  // needn't be predictable, and the existing branch must not be switched or deleted.
  write(hook, '#!/bin/sh\nif ! git symbolic-ref --quiet HEAD >/dev/null; then git branch "kuvo/$(basename "$PWD")" main; fi\n', { mode: 0o755 });
  const roots = [];
  for (let i = 0; i < 2; ++i) {
    const made = await ask("POST", "kuvo/worktrees", { project });
    assert.equal(made.status, 200, made.text);
    const { root, branch, base } = made.json;
    assert.equal(fs.realpathSync(path.dirname(root)), fs.realpathSync(parent));
    assert.equal(base, "topic");
    const inUse = "kuvo/" + path.basename(root);
    if (i === 0) {
      assert.equal(branch, inUse + "-2");
      assert.equal(git(env, project, "rev-parse", inUse), git(env, project, "rev-parse", "main"));
      fs.rmSync(hook);
    } else {
      assert.ok(branch === inUse || branch === inUse + "-2", branch);
    }
    assert.equal(git(env, root, "rev-parse", "HEAD"), head);
    assert.equal(fs.readFileSync(path.join(root, "file"), "utf8"), "Topic\n");
    roots.push(root);
  }
  assert.notEqual(roots[0], roots[1]);
  assert.equal(fs.readFileSync(path.join(parent, "existing", "sentinel"), "utf8"), "Keep this.");
  assert.equal(fs.readFileSync(path.join(project, "file"), "utf8"), "Uncommitted\n");
  assert.equal(git(env, project, "symbolic-ref", "--short", "HEAD"), "topic");
  // On Unix, temporarily make the native inventory unreadable without changing its contents.
  // (Windows file watchers can hold the directory open against rename.)
  if (process.platform !== "win32") {
    const sessions = path.join(here.home, "agents", "sessions");
    const kept = sessions + "-kept";
    const existed = fs.existsSync(sessions);
    if (existed) fs.renameSync(sessions, kept);
    write(sessions, "Not a directory.");
    try {
      assert.equal((await ask("GET", "kuvo/worktrees")).status, 503);
      assert.ok(roots.every(root => fs.existsSync(root)));
    } finally {
      fs.rmSync(sessions);
      if (existed) fs.renameSync(kept, sessions);
    }
    assert.equal((await ask("GET", "kuvo/worktrees")).status, 200);
  }
  assert.equal(here.engine.asked.some(row => row.path === "/api/worktree"), false);
});
